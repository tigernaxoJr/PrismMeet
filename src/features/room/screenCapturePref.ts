import { ref, watch } from "vue";
import { nativeShareApi, type NativeShareSupport } from "@/shared/tauri";

/**
 * How the screen is captured when the user starts presenting:
 * - `system`: the WebView's getDisplayMedia() (default, and what existing users keep)
 * - `native`: OS capture in Rust, sent by a native libwebrtc PeerConnection
 * Changing it applies from the next time sharing starts.
 */
export type ScreenCaptureMode = "system" | "native";

const KEY = "meetp2p.screenCapture";

function load(): ScreenCaptureMode {
  try {
    return localStorage.getItem(KEY) === "native" ? "native" : "system";
  } catch {
    return "system";
  }
}

export const screenCaptureMode = ref<ScreenCaptureMode>(load());

watch(screenCaptureMode, (mode) => {
  try {
    localStorage.setItem(KEY, mode);
  } catch {
    // Private mode / blocked storage: the choice just lasts for this session.
  }
});

let supportPromise: Promise<NativeShareSupport> | null = null;

/** Whether native capture works in this build on this OS (cached; never rejects). */
export function nativeShareSupport(): Promise<NativeShareSupport> {
  supportPromise ??= nativeShareApi.support().catch(
    (err): NativeShareSupport => ({
      supported: false,
      platform: "unknown",
      reason: `無法載入原生擷取元件（${String(err)}）`,
      system_picker: false,
      system_audio: false,
      encoder_backends: [],
      video_codecs: [],
    }),
  );
  return supportPromise;
}
