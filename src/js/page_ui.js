  // ---- 3/3: v1.0 ではキーバー・F1・F9・トーストはネイティブ（Direct2D）。ページに残すのは寸法の CSS 変数と決済画面の自動切替だけ ----
  const syncKeyBar = () => {
    if (!canRun()) return;
    const bsNow = cfg.bar_state || {};
    const z = Number(cfg.zoom) > 0.1 ? Number(cfg.zoom) : 1;
    const bh = Number(cfg.bar_h) > 0 ? Number(cfg.bar_h) : 36;
    if (document.documentElement) {
      document.documentElement.style.setProperty("--ap-z", String(z));
      document.documentElement.style.setProperty("--ap-bar-css", bsNow.mv_fullscreen ? "0px" : `${bh / z}px`);
    }
  };

  // 課金・購入の確認が出たら DMM 画面ごと表示する（F2 と同じ）
  const SKIP_TAGS = new Set(["SCRIPT", "STYLE", "LINK", "META", "IMG", "SVG", "PATH", "BR", "HR"]);
  const looksPayment = (n) => {
    if (!n || n.nodeType !== 1 || SKIP_TAGS.has(n.tagName) || (n.id || "").startsWith("ap-")) return false;
    if (n.closest && n.closest("#ap-addbar")) return false;
    const text = (n.textContent || "").slice(0, 1200);
    return /購入しますか|購入確認/.test(text);
  };
  let autoFullDone = false;
  const payObserver = new MutationObserver((muts) => {
    if (!isDmmGamePage || !lean || autoFullDone) return;
    for (const m of muts) {
      for (const n of m.addedNodes) {
        if (looksPayment(n)) {
          autoFullDone = true;
          payObserver.disconnect();
          lean = false;
          lastReportedW = lastReportedH = 0;
          apply();
          send({ t: "mode", lean: false });
          send({ t: "auto_full", reason: "payment" });
          return;
        }
      }
    }
  });

  // Esc でネイティブの F1 / F9 を閉じる（ゲーム画面にフォーカスがあるとき）
  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape") send({ t: "esc" });
  });

  const boot = () => {
    if (!canRun()) return;
    if (isDmmGamePage) {
      startWatch();
      const root = document.body || document.documentElement;
      if (root) payObserver.observe(root, { childList: true, subtree: true });
    }
    // 読み直すと、ページは起動した時の音量・FPS 上限などに戻る。今の値を本体に送り直してもらう（DMM 以外のゲームも）
    if (isDmmGamePage || isExternalGame()) send({ t: "page_ready" });
    if (isDmmGamePage || isDmmBrowsePage || isExternalGame()) {
      startMetaWatch();
    }
    apply();
    syncKeyBar();
  };
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", boot);
  } else {
    boot();
  }
})();
