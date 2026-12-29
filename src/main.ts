import { createApp } from "vue";
import App from "./App.vue";
import "./style.css";

createApp(App).mount("#app");

if (localStorage.getItem("meetp2p.recorderBench") === "1") {
  void import("./features/recorder/bench").then(({ recorderBench, recorderMic }) => {
    if (localStorage.getItem("meetp2p.recorderBench") === "1") {
      window.__prismRecorderBench = recorderBench;
      window.__prismRecorderMic = recorderMic;
    }
  });
}
