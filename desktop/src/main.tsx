import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import messages from "./messages.json";
import "./style.css";

const locale = /^zh(-Hans)?(-CN|-SG|-MY)?$/i.test(navigator.language) ? "zh-CN" : "en-US";
const t = messages[locale];
document.documentElement.lang = locale;

function App() {
  const [host, setHost] = useState<{ version: string } | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let active = true;
    invoke<{ version: string }>("desktop_info").then(
      (value) => { if (active) setHost(value); },
      () => { if (active) setFailed(true); },
    );
    return () => { active = false; };
  }, []);

  return <div className="app">
    <header><strong>Twinny</strong><span>{t.workspace}</span><small role="status">{host ? `${t.version} ${host.version}` : failed ? t.hostUnavailable : t.loading}</small></header>
    <main>
      <aside><h2>{t.sessions}</h2><p>{t.sessionUnavailable}</p></aside>
      <section><h1>{t.activity}</h1><p>{t.activityUnavailable}</p></section>
      <aside><h2>{t.review}</h2><p>{t.reviewUnavailable}</p><h2>{t.release}</h2><p>{t.releaseUnavailable}</p></aside>
    </main>
  </div>;
}

createRoot(document.getElementById("root")!).render(<App />);
