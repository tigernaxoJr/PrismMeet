//! PipeWire capture of every application's playback except our own process tree.
//!
//! Instead of recording the sink monitor (which would include the meeting audio this app plays
//! and echo it back to the room), we create an unconnected input stream and link each other
//! application's `Stream/Output/Audio` ports into it ourselves. PipeWire mixes multiple links
//! into one input port, and adding a link does not disturb the app's normal playback.
//!
//! Built only with the `pipewire` cargo feature (needs libpipewire-0.3 headers and clang).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use pw::types::ObjectType;

use crate::CaptureError;
use crate::system_audio::{CHANNELS, Chunker, EndSink, SAMPLE_RATE};

// spa_audio_channel values (spa/param/audio/raw.h); stable ABI.
const SPA_AUDIO_CHANNEL_FL: u32 = 3;
const SPA_AUDIO_CHANNEL_FR: u32 = 4;

#[derive(Clone)]
struct PortInfo {
    node: u32,
    output: bool,
    monitor: bool,
    channel: String,
}

struct Graph {
    core: pw::core::Core,
    own_pids: OwnTree,
    our_node: Option<u32>,
    /// Playback streams of other apps that we capture.
    app_nodes: HashSet<u32>,
    ports: HashMap<u32, PortInfo>,
    /// (output port, input port) -> link proxy; dropping the proxy removes the link.
    links: HashMap<(u32, u32), pw::link::Link>,
}

impl Graph {
    fn our_input(&self, channel: &str) -> Option<u32> {
        let our = self.our_node?;
        self.ports
            .iter()
            .find(|(_, p)| p.node == our && !p.output && p.channel == channel)
            .map(|(id, _)| *id)
    }

    /// Link every captured app output port to the matching input port(s) of our stream.
    fn reconcile(&mut self) {
        let Some(our) = self.our_node else { return };
        let (Some(in_l), Some(in_r)) = (self.our_input("FL"), self.our_input("FR")) else {
            return;
        };

        let mut wanted: Vec<(u32, u32, u32)> = Vec::new(); // (out_node, out_port, in_port)
        for (&pid, p) in &self.ports {
            if !p.output || p.monitor || !self.app_nodes.contains(&p.node) {
                continue;
            }
            let targets: &[u32] = match p.channel.as_str() {
                "FL" | "RL" | "SL" | "FLC" => &[in_l],
                "FR" | "RR" | "SR" | "FRC" => &[in_r],
                "MONO" | "FC" | "" => &[in_l, in_r],
                _ => &[],
            };
            for &t in targets {
                wanted.push((p.node, pid, t));
            }
        }

        let wanted_keys: HashSet<(u32, u32)> = wanted.iter().map(|&(_, o, i)| (o, i)).collect();
        self.links.retain(|k, _| wanted_keys.contains(k));

        for (out_node, out_port, in_port) in wanted {
            if self.links.contains_key(&(out_port, in_port)) {
                continue;
            }
            let props = properties! {
                "link.output.node" => out_node.to_string(),
                "link.output.port" => out_port.to_string(),
                "link.input.node" => our.to_string(),
                "link.input.port" => in_port.to_string(),
                "object.linger" => "false",
            };
            match self.core.create_object::<pw::link::Link>("link-factory", &props) {
                Ok(link) => {
                    self.links.insert((out_port, in_port), link);
                }
                Err(err) => tracing::warn!(%err, out_port, in_port, "pipewire link failed"),
            }
        }
    }
}

/// Our pid plus a way to tell whether another pid descends from it (WebKitWebProcess etc.).
struct OwnTree {
    root: u32,
    cache: HashMap<u32, bool>,
}

impl OwnTree {
    fn contains(&mut self, pid: u32) -> bool {
        if let Some(&hit) = self.cache.get(&pid) {
            return hit;
        }
        let mut cur = pid;
        let mut hit = false;
        for _ in 0..64 {
            if cur == self.root {
                hit = true;
                break;
            }
            match parent_pid(cur) {
                Some(p) if p > 1 && p != cur => cur = p,
                _ => break,
            }
        }
        self.cache.insert(pid, hit);
        hit
    }
}

fn parent_pid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // "pid (comm) state ppid ..." — comm may contain spaces/parens, so split after the last ')'.
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

pub(crate) fn run(
    stop: Arc<AtomicBool>,
    ready: mpsc::Sender<Result<(), CaptureError>>,
    chunker: Chunker,
    on_end: EndSink,
) {
    match run_inner(stop, &ready, chunker) {
        Ok(None) => {}
        Ok(Some(msg)) => on_end(msg),
        Err(err) => {
            // If startup already succeeded this send is a no-op on a closed channel.
            let msg = err.to_string();
            if ready.send(Err(CaptureError::Os(msg.clone()))).is_err() {
                on_end(msg);
            }
        }
    }
}

fn run_inner(
    stop: Arc<AtomicBool>,
    ready: &mpsc::Sender<Result<(), CaptureError>>,
    chunker: Chunker,
) -> Result<Option<String>, pw::Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoop::new(None)?;
    let context = pw::context::Context::new(&mainloop)?;
    let core = context.connect(None)?;
    let registry = core.get_registry()?;

    let graph = Rc::new(RefCell::new(Graph {
        core: core.clone(),
        own_pids: OwnTree {
            root: std::process::id(),
            cache: HashMap::new(),
        },
        our_node: None,
        app_nodes: HashSet::new(),
        ports: HashMap::new(),
        links: HashMap::new(),
    }));
    let failure: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

    // ---- registry: track other apps' playback nodes and all audio ports
    let g_add = graph.clone();
    let g_remove = graph.clone();
    let _registry_listener = registry
        .add_listener_local()
        .global(move |global| {
            let Some(props) = global.props else { return };
            let mut g = g_add.borrow_mut();
            match global.type_ {
                ObjectType::Node => {
                    if props.get("media.class") != Some("Stream/Output/Audio") {
                        return;
                    }
                    let pid = props.get("application.process.id").and_then(|p| p.parse::<u32>().ok());
                    if pid.is_some_and(|pid| g.own_pids.contains(pid)) {
                        return; // our own playback (the meeting audio)
                    }
                    g.app_nodes.insert(global.id);
                }
                ObjectType::Port => {
                    let Some(node) = props.get("node.id").and_then(|n| n.parse().ok()) else {
                        return;
                    };
                    g.ports.insert(
                        global.id,
                        PortInfo {
                            node,
                            output: props.get("port.direction") == Some("out"),
                            monitor: props.get("port.monitor") == Some("true"),
                            channel: props.get("audio.channel").unwrap_or("").to_string(),
                        },
                    );
                }
                _ => return,
            }
            g.reconcile();
        })
        .global_remove(move |id| {
            let mut g = g_remove.borrow_mut();
            g.app_nodes.remove(&id);
            g.ports.remove(&id);
            g.ports.retain(|_, p| p.node != id);
            g.reconcile();
        })
        .register();

    // ---- our capture stream (not autoconnected; we link into it)
    let stream = pw::stream::Stream::new(
        &core,
        "meetp2p-system-audio",
        properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
            *pw::keys::NODE_NAME => "meetp2p-system-audio",
            "node.autoconnect" => "false",
        },
    )?;

    let g_state = graph.clone();
    let f_state = failure.clone();
    let loop_on_error = mainloop.clone();
    let _stream_listener = stream
        .add_local_listener_with_user_data(chunker)
        .state_changed(move |s, _, _, new| match new {
            pw::stream::StreamState::Paused | pw::stream::StreamState::Streaming => {
                let id = s.node_id();
                let mut g = g_state.borrow_mut();
                if g.our_node != Some(id) {
                    g.our_node = Some(id);
                    g.reconcile();
                }
            }
            pw::stream::StreamState::Error(msg) => {
                *f_state.borrow_mut() = Some(format!("PipeWire 串流錯誤：{msg}"));
                loop_on_error.quit();
            }
            _ => {}
        })
        .process(|s, chunker| {
            let Some(mut buffer) = s.dequeue_buffer() else { return };
            let datas = buffer.datas_mut();
            let Some(data) = datas.first_mut() else { return };
            let size = data.chunk().size() as usize;
            let Some(bytes) = data.data() else { return };
            let bytes = &bytes[..size.min(bytes.len())];
            let samples: Vec<f32> = bytes
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect();
            chunker.push(&samples);
        })
        .register()?;

    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_rate(SAMPLE_RATE);
    info.set_channels(CHANNELS as u32);
    let mut position = [0u32; 64];
    position[0] = SPA_AUDIO_CHANNEL_FL;
    position[1] = SPA_AUDIO_CHANNEL_FR;
    info.set_position(position);
    let format = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    let bytes: Vec<u8> = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(format),
    )
    .map_err(|_| pw::Error::CreationFailed)?
    .0
    .into_inner();
    let mut params = [spa::pod::Pod::from_bytes(&bytes).ok_or(pw::Error::CreationFailed)?];

    stream.connect(
        spa::utils::Direction::Input,
        None,
        pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;

    let _ = ready.send(Ok(()));

    // ---- poll the stop flag from the loop
    let loop_for_timer = mainloop.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        if stop.load(Ordering::SeqCst) {
            loop_for_timer.quit();
        }
    });
    timer
        .update_timer(Some(Duration::from_millis(50)), Some(Duration::from_millis(50)))
        .into_result()
        .map_err(|_| pw::Error::CreationFailed)?;

    mainloop.run();

    graph.borrow_mut().links.clear();
    let _ = stream.disconnect();
    let failure = failure.borrow_mut().take();
    Ok(failure)
}
