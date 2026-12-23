  // ---- 2/4: メインフレーム制御・解像度検出・Multi-View 対応・メタ自動取得 ----
  const isLauncher = () =>
    !!(document.documentElement && document.documentElement.dataset && document.documentElement.dataset.dfpLauncher === "1");
  const isDmmGamePage =
    location.hostname === "play.games.dmm.com" || location.hostname === "play.games.dmm.co.jp";
  const isDmmBrowsePage =
    location.hostname === "games.dmm.com" || location.hostname === "games.dmm.co.jp";
  const isExternalGame = () =>
    !!cfg.external_game && !isDmmGamePage && !isDmmBrowsePage && !isLauncher() && window.top === window;

  const canRun = () => isDmmGamePage || isDmmBrowsePage || isLauncher() || isExternalGame();

  let cfg = Object.assign(
    {
      hide_outer_dom: true,
      no_clip_path: true,
      strip_outer_iframes: true,
      keep_bg_active: true,
      gpu_vram_offload: true,
      fps_limit: 0,
      session_vol: 1,
      css_filter: "off",
      gpu_capture: false,
      multi_view: false,
      mv_fullscreen: false,
      zoom: 1,
      scale: 1,
      bar_h: 36,
      game_w: 0,
      game_h: 0,
      offset_x: 0,
      offset_y: 0,
      unregistered_game: false,
      disabled_fkeys: 0,
      color: { b: 0, c: 0, s: 0, w: 0 },
      bar_state: {},
    },
    window.__apInitCfg || {},
  );

  let lean = true;
  let target = null;
  let styleEl = null;

  // ゲームページの読み込み開始〜ゲーム枠を見つけるまで、DMM の白い外枠を見せない黒い幕（最長 8 秒で必ず外す）
  let bootMask = null;
  let bootMaskDone = false;
  const dropBootMask = () => {
    bootMaskDone = true;
    if (bootMask) {
      bootMask.remove();
      bootMask = null;
    }
  };
  if (isDmmGamePage && window.top === window) {
    // 外枠の画像（ほかのゲームのアイコン約 130 枚・3.3 MB。開くたびに取り直していた）は、画面に出るまで読み込ませない。
    // ブラウザ標準の遅延読み込みを使う。display:none の間は読み込まれず、外枠を表示すればふつうに読み込まれる
    if (cfg.hide_outer_dom) {
      const create = document.createElement;
      document.createElement = function (name) {
        const el = create.apply(this, arguments);
        if (el instanceof HTMLImageElement) el.loading = "lazy";
        return el;
      };
    }
    // 文書を作った瞬間は <html> がまだ無いので、出来た時点で幕を付ける
    const attachBootMask = () => {
      if (bootMaskDone || bootMask || !document.documentElement) return;
      bootMask = document.createElement("style");
      bootMask.id = "ap-boot-mask";
      bootMask.textContent =
        "html,body{background:#000!important}body>*:not(#ap-keybar):not(#ap-menu):not(#ap-help):not(#ap-toast){visibility:hidden!important}" +
        (cfg.hide_outer_dom ? "img[loading=lazy]{display:none!important}" : "");
      document.documentElement.appendChild(bootMask);
    };
    if (document.documentElement) {
      attachBootMask();
    } else {
      const mo = new MutationObserver(() => {
        if (document.documentElement) {
          mo.disconnect();
          attachBootMask();
        }
      });
      mo.observe(document, { childList: true });
    }
    setTimeout(dropBootMask, 8000);
  }
  let detectedW = 1280;
  let detectedH = 720;
  let dmmFixedW = 0;
  let dmmFixedH = 0;
  let lockedPctFrameW = 0;
  let innerBounds = null;
  let lastSentLean = null;
  let lastLeanTarget = null;
  let lastReportedW = 0;
  let lastReportedH = 0;
  let docObserver = null;
  let parentObserver = null;
  let pollTimer = null;
  let delayedSweep = null;
  let lastSentMetaTitle = "";
  let lastSentMetaIcon = "";
  let renderedIconUrl = "";
  let addBarDismissed = false;
  let addBarEl = null;
  let capturedTitle = "";
  let capturedIconUrl = "";
  let capturedIconData = "";

  const isPlaceholderTitle = (s) => {
    const t = String(s || "")
      .trim()
      .replace(/[.。…!！\s]+$/g, "")
      .trim();
    if (!t) return true;
    return /^(now\s*loading|loading|読み込み中|ロード中|prev|dmm\s*games|fanza\s*games|dmm|fanza|untitled|about:blank|無題)$/i.test(t);
  };
  const cleanTitle = (raw) => {
    let s = String(raw || "").replace(/\s+/g, " ").trim();
    s = s.replace(/^(?:【[^】]*】|\[[^\]]*\])\s*/g, "").trim();
    s = s.replace(/\s*(?:｜|\s\|\s|\s-\s*(?:オンラインゲーム|DMM|FANZA|公式|ブラウザゲーム|基本無料|Official)).*$/i, "").trim();
    s = s.replace(/\s*(?:公式サイト|公式ページ|オフィシャルサイト)$/i, "").trim();
    const m = s.match(/^(.{4,}?)\s*(?:〜[^〜]+〜|～[^～]+～|~[^~]+~)$/);
    if (m) s = m[1].trim();
    return s.replace(/(?:\s[-–—]+|[\s\/／|｜:：]+)$/, "").trim().slice(0, 40);
  };
  const resolvePageTitle = (preferH1) => {
    const out = [];
    const og = document.querySelector('meta[property="og:title"]');
    if (og) out.push(og.getAttribute("content") || "");
    const tw = document.querySelector('meta[name="twitter:title"]');
    if (tw) out.push(tw.getAttribute("content") || "");
    if (preferH1) {
      const h1 = document.querySelector("h1");
      if (h1) out.push(h1.textContent || "");
    }
    out.push(document.title || "");
    for (const r of out) {
      const c = cleanTitle(r);
      if (!isPlaceholderTitle(c)) return c;
    }
    return "";
  };

  // Multi-View タイル内でクリック／フォーカスしたときに親へアクティブ通知を送る
  // また、DMM/FANZA フロントエンド更新で古いキャッシュ HTML が 403/404 の旧 JS を読んで真っ暗になった場合を検知し自動ハードリロードする
  if (isDmmGamePage) {
    let staleAssetFailed = false;
    let hardReloadSent = false;
    const triggerStaleHardReload = () => {
      if (hardReloadSent) return;
      if (document.getElementById("game_frame")) return;
      // 1 回目はふつうの読み直し、30 秒以内にまた起きたらキャッシュを使わない読み直し、それでも直らなければ止める
      let hard = false;
      try {
        const prev = Number(sessionStorage.getItem("dfp_stale_reload_ts") || "0");
        const recent = prev && Date.now() - prev < 30000;
        if (recent && sessionStorage.getItem("dfp_stale_reload_hard") === "1") return;
        hard = !!recent;
        sessionStorage.setItem("dfp_stale_reload_ts", String(Date.now()));
        sessionStorage.setItem("dfp_stale_reload_hard", hard ? "1" : "0");
      } catch (e) {}
      hardReloadSent = true;
      send({ t: "hard_reload", reason: "stale_shell", hard });
    };
    const checkStaleShell = () => {
      if (hardReloadSent || document.getElementById("game_frame")) return;
      const root = document.getElementById("root");
      const emptyRoot = !root || !root.firstElementChild;
      if (!emptyRoot) return;
      let badAsset = staleAssetFailed;
      if (!badAsset && typeof performance !== "undefined" && performance.getEntriesByType) {
        try {
          for (const r of performance.getEntriesByType("resource")) {
            if (
              r &&
              typeof r.name === "string" &&
              /\/assets\/.*\.(js|css)(\?|$)/i.test(r.name) &&
              (r.responseStatus === 403 || r.responseStatus === 404)
            ) {
              badAsset = true;
              break;
            }
          }
        } catch (e) {}
      }
      if (badAsset) {
        triggerStaleHardReload();
      }
    };
    window.addEventListener(
      "error",
      (ev) => {
        const el = ev && ev.target;
        if (!el || (el.tagName !== "SCRIPT" && el.tagName !== "LINK")) return;
        const u = el.src || el.href || "";
        if (/^https:\/\/play\.games\.dmm\.(com|co\.jp)\/assets\//i.test(u)) {
          staleAssetFailed = true;
          setTimeout(checkStaleShell, 400);
        }
      },
      true,
    );
    setTimeout(checkStaleShell, 2500);
    setTimeout(checkStaleShell, 5500);

    window.addEventListener(
      "pointerdown",
      () => {
        if (cfg.multi_view) send({ t: "tile_focus" });
      },
      { passive: true },
    );
    window.addEventListener("focus", () => {
      if (cfg.multi_view) send({ t: "tile_focus" });
    });
  }

  const innerBoundsMode = () => {
    if (!innerBounds) return "none";
    const iw = innerBounds.w;
    const ih = innerBounds.h;
    if (iw < 640 || ih < 400 || iw > 2560 || ih > 1440) return "none";
    const aspect = iw / ih;
    if (aspect < 1.1 || aspect > 2.5) return "none";
    const manualOffset = (Number(cfg.offset_x) || 0) !== 0 || (Number(cfg.offset_y) || 0) !== 0;
    if (manualOffset) return "none";
    if (cfg.game_w < 320 || cfg.game_h < 240) return "full";
    if (dmmFixedW >= 320 && innerBounds.ox >= 32 && iw <= cfg.game_w + 16 && ih <= cfg.game_h + 16) {
      return "full";
    }
    if (
      (innerBounds.ox >= 2 || innerBounds.oy >= 2) &&
      innerBounds.ox <= 240 &&
      innerBounds.oy <= 240 &&
      Math.abs(iw - cfg.game_w) <= 64 &&
      ih >= cfg.game_h - innerBounds.oy - 64 &&
      ih <= cfg.game_h + 64
    ) {
      return "offset";
    }
    // 設定やカタログの寸法より実際のゲームが小さく、縦横比が同じとき（例：1280x720 の設定で中身は 1136x640）は実測を使う
    if (
      iw <= cfg.game_w + 16 &&
      ih <= cfg.game_h + 16 &&
      iw >= cfg.game_w * 0.5 &&
      Math.abs(aspect - cfg.game_w / cfg.game_h) <= 0.06
    ) {
      return "full";
    }
    if (iw > cfg.game_w + 24 || ih > cfg.game_h + 24) {
      return "full";
    }
    return "none";
  };

  const activeW = () => (innerBoundsMode() === "full" ? innerBounds.w : (cfg.game_w >= 320 ? cfg.game_w : detectedW));
  const activeH = () => (innerBoundsMode() === "full" ? innerBounds.h : (cfg.game_h >= 240 ? cfg.game_h : detectedH));
  const activeOx = () => (innerBoundsMode() !== "none" ? innerBounds.ox : (Number(cfg.offset_x) || 0));
  const activeOy = () => (innerBoundsMode() !== "none" ? innerBounds.oy : (Number(cfg.offset_y) || 0));

  const MASK_IDS = ["ap-mask-l", "ap-mask-r", "ap-mask-t", "ap-mask-b"];

  const ensureMasks = (want) => {
    if (!document.body) return;
    if (!want) {
      for (const id of MASK_IDS) {
        const el = document.getElementById(id);
        if (el) el.remove();
      }
      return;
    }
    for (const id of MASK_IDS) {
      if (!document.getElementById(id)) {
        const d = document.createElement("div");
        d.id = id;
        d.className = "ap-mask";
        document.body.appendChild(d);
      }
    }
  };

  const parsePxOnly = (v) => {
    if (!v) return 0;
    const s = String(v).trim();
    if (!/^\d+(\.\d+)?(px)?$/i.test(s)) return 0;
    const n = Math.round(parseFloat(s));
    return n >= 240 && n <= 3840 ? n : 0;
  };

  const detectFrameSize = (el) => {
    if (!el) return;
    const varW = el.style ? el.style.getPropertyValue("--game-frame-width") : "";
    const varH = el.style ? el.style.getPropertyValue("--game-frame-height") : "";
    dmmFixedW = parsePxOnly(varW) || parsePxOnly(el.getAttribute("width"));
    dmmFixedH = parsePxOnly(varH) || parsePxOnly(el.getAttribute("height"));

    let w = dmmFixedW;
    let h = dmmFixedH;
    if (!w) w = cfg.game_w >= 320 ? cfg.game_w : 1280;
    if (!h) h = cfg.game_h >= 240 ? cfg.game_h : 720;
    const ox = Number(cfg.offset_x) || 0;
    if (dmmFixedW > 0 && ox > 0 && w > ox * 2 + 320 && cfg.game_w === 0) {
      w -= ox * 2;
    }
    if (w >= 320 && w <= 2560 && h >= 240 && h <= 1440) {
      detectedW = w;
      detectedH = h;
    }
  };

  const computeIframeCssSize = (gw, gh, ox, oy) => {
    const w = dmmFixedW >= 320
      ? Math.max(dmmFixedW, gw + Math.max(0, ox))
      : (ox > 0 ? Math.max(lockedPctFrameW, gw + ox) : gw);
    const h = dmmFixedW >= 320 && dmmFixedH >= 240
      ? Math.max(dmmFixedH, gh + Math.max(0, oy))
      : (oy > 0 ? gh + oy : gh);
    return { w, h };
  };

  const buildColorFilterParts = () => {
    const col = cfg.color || {};
    const parts = [];
    const b = Number(col.b) || 0;
    const c = Number(col.c) || 0;
    const s = Number(col.s) || 0;
    const w = Number(col.w) || 0;
    if (b !== 0) parts.push(`brightness(${(1 + b / 100).toFixed(2)})`);
    if (c !== 0) parts.push(`contrast(${(1 + c / 100).toFixed(2)})`);
    if (s !== 0) parts.push(`saturate(${(1 + s / 100).toFixed(2)})`);
    if (w > 0) parts.push(`sepia(${((w / 100) * 0.42).toFixed(2)})`);
    return parts;
  };

  // ゲーム画面の今の置き方（コントローラー・キー割り当て padmap.js が押す場所の計算に使う）
  let gameBox = null;
  const buildCss = () => {
    const gw = activeW();
    const gh = activeH();
    const ox = activeOx();
    const oy = activeOy();
    const sc = Number(cfg.scale) > 0.05 ? Number(cfg.scale) : 1;
    const scX = Number(cfg.scale_x) > 0.05 ? Number(cfg.scale_x) : sc;
    const scY = Number(cfg.scale_y) > 0.05 ? Number(cfg.scale_y) : sc;
    const dispW = gw * scX;
    const dispH = gh * scY;
    gameBox = { gpu: !!cfg.gpu_capture, gw, gh, sc, dispW, dispH, mv: !!cfg.multi_view };
    const bgc = /^#[0-9a-f]{6}$/.test(cfg.bar_color || "") ? cfg.bar_color : "#000";
    const barCss = cfg.multi_view ? "0px" : "var(--ap-bar-css, 36px)";
    let sizeCss = `max-width:none!important;max-height:none!important;background:${bgc}!important;box-sizing:content-box!important;`;
    if (dmmFixedW < 320) {
      const { w: frameCssW, h: frameCssH } = computeIframeCssSize(gw, gh, ox, oy);
      sizeCss = `width:${frameCssW}px!important;height:${frameCssH}px!important;${sizeCss}`;
    } else if (oy > 0 && (dmmFixedH === 0 || dmmFixedH < gh + oy)) {
      sizeCss = `height:${gh + oy}px!important;${sizeCss}`;
    }
    const tfCss = (Math.abs(scX - 1) > 0.001 || Math.abs(scY - 1) > 0.001)
      ? `transform-origin:0 0!important;transform:scale(${scX},${scY})!important;`
      : (cfg.gpu_vram_offload
        ? `transform-origin:0 0!important;transform:translateZ(0)!important;will-change:transform!important;`
        : `transform-origin:0 0!important;transform:none!important;`);

    const outerHide = cfg.hide_outer_dom
      ? `body *:not([data-ap-keep]):not(#ap-menu):not(#ap-menu *):not(#ap-toast):not(#ap-toast *):not(#ap-keybar):not(#ap-keybar *):not(#ap-help):not(#ap-help *):not(#ap-addbar):not(#ap-addbar *):not(#ap-mem-alert):not(#ap-mem-alert *):not(#ap-drag-hint):not(#ap-select):not(#ap-select *):not(.ap-mask):not([data-ap-pay-dialog]):not([data-ap-pay-dialog] *){display:none!important}
[data-ap-keep]:not([data-ap-game]){visibility:hidden!important;position:static!important;transform:none!important;filter:none!important;margin:0!important;padding:0!important;border:0!important;background:none!important}`
      : `body *{visibility:hidden!important}`;

    let filterCss = "";
    if (!cfg.gpu_capture) {
      const fParts = [];
      fParts.push(...buildColorFilterParts());
      const renderCss = cfg.css_filter === "pixelated" ? "image-rendering:pixelated!important;" : "";
      filterCss = (fParts.length ? `filter:${fParts.join(" ")}!important;` : "") + renderCss;
    }

    if (cfg.gpu_capture) {
      return `html,body{overflow:hidden!important;background:${bgc}!important;margin:0!important;padding:0!important}
${outerHide}
iframe[data-ap-game]{visibility:visible!important;position:fixed!important;left:${-(ox * sc)}px!important;top:${-(oy * sc)}px!important;${sizeCss}${tfCss}z-index:2147483640!important;margin:0!important;padding:0!important;border:0!important}`;
    }

    const frameCss = cfg.no_clip_path
      ? `iframe[data-ap-game]{visibility:visible!important;position:fixed!important;left:calc((100vw - ${dispW}px) / 2 - ${ox * scX}px)!important;top:calc((100vh - ${barCss} - ${dispH}px) / 2 - ${oy * scY}px)!important;${sizeCss}${tfCss}z-index:2147483640!important;margin:0!important;padding:0!important;border:0!important;${filterCss}}
.ap-mask{visibility:visible!important;display:block!important;position:fixed!important;background:${bgc}!important;pointer-events:none!important;z-index:2147483641!important}
#ap-mask-l{left:0;top:0;bottom:0;width:max(0px,calc((100vw - ${dispW}px) / 2))}
#ap-mask-r{right:0;top:0;bottom:0;width:max(0px,calc((100vw - ${dispW}px) / 2))}
#ap-mask-t{left:0;right:0;top:0;height:max(0px,calc((100vh - ${barCss} - ${dispH}px) / 2))}
#ap-mask-b{left:0;right:0;bottom:0;height:max(${barCss},calc((100vh - ${barCss} - ${dispH}px) / 2 + ${barCss} + 0.5px))}`
      : `iframe[data-ap-game]{visibility:visible!important;position:fixed!important;left:calc((100vw - ${dispW}px) / 2 - ${ox * scX}px)!important;top:calc((100vh - ${barCss} - ${dispH}px) / 2 - ${oy * scY}px)!important;${sizeCss}${tfCss}clip-path:inset(${oy}px ${ox}px calc(100% - ${gh + oy}px) ${ox}px)!important;z-index:2147483640!important;margin:0!important;padding:0!important;border:0!important;${filterCss}}`;

    return `html,body{overflow:hidden!important;background:${bgc}!important;margin:0!important;padding:0!important}
${outerHide}
${frameCss}`;
  };

  const pick = () => {
    const byId = document.getElementById("game_frame");
    if (byId) return byId;
    let best = null,
      area = 0;
    for (const f of document.getElementsByTagName("iframe")) {
      const w = f.offsetWidth,
        h = f.offsetHeight;
      if (w >= 480 && h >= 320 && w * h > area) {
        best = f;
        area = w * h;
      }
    }
    return best;
  };

  const markKeepChain = (el) => {
    for (const old of document.querySelectorAll("[data-ap-keep]")) {
      old.removeAttribute("data-ap-keep");
    }
    let cur = el;
    while (cur && cur !== document.body && cur !== document.documentElement) {
      cur.setAttribute("data-ap-keep", "1");
      cur = cur.parentElement;
    }
  };

  // DMM 自社の枠はここでは触らない（ゲームに要る枠も混ざるため。広告の通信は adblock.rs が止める）。外部の広告枠だけ空白にする
  const isDmmOwnFrame = (src) => {
    try {
      const h = new URL(src, location.href).hostname.toLowerCase();
      return /(^|\.)(dmm\.com|dmm\.co\.jp|dmmgames\.com)$/.test(h);
    } catch (_) {
      return false;
    }
  };
  const AD_OUTER_IFRAME_RE = /(\/ads?\/|\/banner\/|googletagmanager|doubleclick|googlesyndication|i-mobile|bance\.jp|ladsp|zucks|criteo|fluct|microad|fam-8|shinobi|geniee|gssprt|ad-stir|popin|outbrain|taboola|amazon-adsystem|logly\.co\.jp|uzou\.jp|speee-ad|gmossp|gmo-ap|adingo|bypass\.jp|admatrix|ad-generation|d2c\.ne\.jp|maist\.jp|mediba\.jp|yads\.|a8\.net|accesstrade|valuecommerce|twitter\.com|facebook\.com|syndication\.twitter)/i;
  let outerSweepInterval = null;
  const syncOuterIframes = () => {
    if (!target) return;
    const shouldStrip = lean && cfg.strip_outer_iframes;
    for (const f of document.getElementsByTagName("iframe")) {
      if (f === target) continue;
      if (shouldStrip) {
        const src = f.getAttribute("src") || "";
        if (src && !isDmmOwnFrame(src) && AD_OUTER_IFRAME_RE.test(src)) {
          if (!f.hasAttribute("data-ap-orig-src")) {
            f.setAttribute("data-ap-orig-src", src);
          }
          f.setAttribute("src", "about:blank");
        }
      } else {
        const orig = f.getAttribute("data-ap-orig-src");
        if (orig) {
          f.setAttribute("src", orig);
          f.removeAttribute("data-ap-orig-src");
        }
      }
    }
    for (const dlg of document.querySelectorAll('[role="dialog"], dialog[open]')) {
      if (dlg.closest && (dlg.closest("#ap-menu") || dlg.closest("#ap-help") || dlg.closest("#ap-toast"))) continue;
      const txt = (dlg.textContent || "").slice(0, 1000);
      if (/購入しますか|購入確認|DMMポイント|ポイント購入|チャージ|決済|年齢確認/.test(txt)) {
        if (dlg.getAttribute("data-ap-pay-dialog") !== "1") {
          dlg.setAttribute("data-ap-pay-dialog", "1");
        }
      } else if (dlg.hasAttribute("data-ap-pay-dialog")) {
        dlg.removeAttribute("data-ap-pay-dialog");
      }
    }
  };

  const stopHeavyWatch = () => {
    if (docObserver) {
      docObserver.disconnect();
      docObserver = null;
    }
    if (pollTimer) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  };

  let frameResizeObs = null;
  let frameAttrObs = null;
  const watchParentDetach = () => {
    if (parentObserver) {
      parentObserver.disconnect();
      parentObserver = null;
    }
    if (frameResizeObs) {
      frameResizeObs.disconnect();
      frameResizeObs = null;
    }
    if (frameAttrObs) {
      frameAttrObs.disconnect();
      frameAttrObs = null;
    }
    if (!target || !target.parentElement) return;
    parentObserver = new MutationObserver(() => {
      if (!target || !target.isConnected) {
        target = null;
        lockedPctFrameW = 0;
        innerBounds = null;
        lastSentLean = null;
        lastLeanTarget = null;
        startWatch();
        schedule();
      }
    });
    parentObserver.observe(target.parentElement, { childList: true });
    frameAttrObs = new MutationObserver(() => {
      if (!target || !target.isConnected) return;
      const prevW = dmmFixedW;
      const prevH = dmmFixedH;
      detectFrameSize(target);
      if (dmmFixedW !== prevW || dmmFixedH !== prevH) schedule();
    });
    frameAttrObs.observe(target, { attributes: true, attributeFilter: ["style", "width", "height"] });
    if (typeof ResizeObserver === "function") {
      frameResizeObs = new ResizeObserver(() => {
        if (!target || !target.isConnected) return;
        const prevW = dmmFixedW;
        const prevH = dmmFixedH;
        detectFrameSize(target);
        if (dmmFixedW !== prevW || dmmFixedH !== prevH) schedule();
      });
      frameResizeObs.observe(target);
    }
  };

  const sendMetaAndCacheIcon = (id, host) => {
    if (
      (capturedTitle && capturedTitle !== lastSentMetaTitle) ||
      (capturedIconUrl && capturedIconUrl !== lastSentMetaIcon)
    ) {
      lastSentMetaTitle = capturedTitle || lastSentMetaTitle;
      lastSentMetaIcon = capturedIconUrl || lastSentMetaIcon;
      send({ t: "game_meta", id, host, title: capturedTitle, icon_url: capturedIconUrl, icon_data: capturedIconData });
    }
    if (capturedIconUrl && capturedIconUrl !== renderedIconUrl) {
      renderedIconUrl = capturedIconUrl;
      try {
        const img = new Image();
        img.crossOrigin = "anonymous";
        img.onload = () => {
          try {
            const side = Math.min(img.width, img.height);
            if (!side) return;
            const outSize = Math.max(128, Math.min(400, side));
            const cv = document.createElement("canvas");
            cv.width = outSize;
            cv.height = outSize;
            const ctx = cv.getContext("2d");
            ctx.imageSmoothingEnabled = true;
            ctx.imageSmoothingQuality = "high";
            const sx = (img.width - side) / 2;
            const sy = (img.height - side) / 2;
            ctx.drawImage(img, sx, sy, side, side, 0, 0, outSize, outSize);
            capturedIconData = cv.toDataURL("image/png");
            send({ t: "game_meta", id, host, title: capturedTitle, icon_url: capturedIconUrl, icon_data: capturedIconData });
          } catch (e) {}
        };
        img.src = capturedIconUrl;
      } catch (e) {}
    }
  };

  const pickPageIconUrl = () => {
    for (const sel of [
      'meta[property="og:image"]',
      'meta[name="twitter:image"]',
      'link[rel="apple-touch-icon"]',
      'link[rel="apple-touch-icon-precomposed"]',
      'link[rel="icon"]',
    ]) {
      const el = document.querySelector(sel);
      const u = el && (el.getAttribute("content") || el.getAttribute("href"));
      if (!u) continue;
      try {
        const abs = new URL(u, location.href).href;
        if (/^https?:\/\//i.test(abs) && !/(favicon\.ico|webclipicon|logo_r|banner\.|\.svg(\?|$))/i.test(abs)) {
          return abs;
        }
      } catch (e) {}
    }
    return "";
  };

  const extractGameMeta = () => {
    if (!isDmmGamePage) return;
    const m = location.pathname.match(/\/game\/([A-Za-z0-9_-]+)/i);
    if (!m) return;
    const id = m[1];
    const host = location.hostname;
    const t = resolvePageTitle(false);
    if (t) capturedTitle = t;
    const iu = pickPageIconUrl();
    if (iu) capturedIconUrl = iu;
    sendMetaAndCacheIcon(id, host);
  };

  const extractExternalMeta = () => {
    if (!isExternalGame()) return;
    const id = String(cfg.ext_id || "");
    const host = String(cfg.ext_host || location.host || "");
    if (!id || !host) return;
    const t = resolvePageTitle(false);
    if (t) capturedTitle = t;
    const iu = pickPageIconUrl();
    if (iu) capturedIconUrl = iu;
    sendMetaAndCacheIcon(id, host);
  };

  const syncAddBar = () => {
    if (!document.body) return;
    const want = isDmmGamePage && !!cfg.unregistered_game && !cfg.multi_view && !addBarDismissed;
    if (!want) {
      if (addBarEl) {
        addBarEl.remove();
        addBarEl = null;
      }
      return;
    }
    if (!addBarEl || !addBarEl.isConnected) {
      addBarEl = document.createElement("div");
      addBarEl.id = "ap-addbar";
      addBarEl.style.cssText =
        "position:fixed;left:50%;top:10px;transform:translateX(-50%);z-index:2147483646;" +
        "display:flex;align-items:center;gap:10px;padding:8px 14px;border-radius:10px;" +
        "background:#172442;border:2px solid #5a87ff;color:#f0f4ff;box-shadow:0 6px 24px rgba(0,0,0,.78);" +
        'font:bold calc(13px / var(--ap-z,1))/1.3 "Yu Gothic UI","Meiryo",sans-serif;visibility:visible!important';
      const label = document.createElement("span");
      label.id = "ap-addbar-lbl";
      label.style.cssText = "visibility:visible!important";
      const addBtn = document.createElement("button");
      addBtn.type = "button";
      addBtn.textContent = "＋ マイゲームに追加";
      addBtn.style.cssText =
        "padding:5px 12px;border:0;border-radius:6px;background:#3b6cff;color:#fff;font:inherit;cursor:pointer;visibility:visible!important";
      addBtn.onclick = () => {
        send({
          t: "quick_add_current",
          title: isPlaceholderTitle(capturedTitle) ? "" : capturedTitle,
          icon_url: capturedIconUrl || "",
          icon_data: capturedIconData || "",
        });
      };
      const clsBtn = document.createElement("button");
      clsBtn.type = "button";
      clsBtn.textContent = "✕";
      clsBtn.style.cssText =
        "padding:4px 8px;border:1px solid #4d5d85;border-radius:6px;background:#253152;color:#cfd9f5;font:inherit;cursor:pointer;visibility:visible!important";
      clsBtn.onclick = () => {
        addBarDismissed = true;
        syncAddBar();
      };
      addBarEl.appendChild(label);
      addBarEl.appendChild(addBtn);
      addBarEl.appendChild(clsBtn);
      document.body.appendChild(addBarEl);
    }
    const lbl = document.getElementById("ap-addbar-lbl");
    if (lbl) lbl.textContent = `🎮 「${capturedTitle || "このゲーム"}」をランチャーに登録しますか？`;
  };

  let detailBarEl = null;
  let detailBarDismissed = false;
  let detailPath = "";
  let detailId = "";
  let detailHost = "";
  let detailTitle = "";
  let detailIconUrl = "";
  const syncDetailAddBar = () => {
    if (!isDmmBrowsePage || cfg.multi_view || !document.body) return;
    if (location.pathname !== detailPath) {
      detailPath = location.pathname;
      detailTitle = "";
      detailIconUrl = "";
      detailBarDismissed = false;
      const oldBtn = document.getElementById("ap-detailbar-btn");
      if (oldBtn) {
        oldBtn.textContent = "＋ マイゲームに追加（アイコン自動取得）";
        oldBtn.style.background = "#3b6cff";
      }
    }
    if (detailBarDismissed) return;
    const m = location.pathname.match(/^\/detail\/([A-Za-z0-9_-]+)/i);
    if (!m) {
      if (detailBarEl) { detailBarEl.remove(); detailBarEl = null; }
      return;
    }
    detailId = m[1];
    detailHost = location.hostname === "games.dmm.co.jp" ? "play.games.dmm.co.jp" : "play.games.dmm.com";
    const resolvedTitle = resolvePageTitle(true);
    if (resolvedTitle) detailTitle = resolvedTitle;

    let foundIcon = "";
    const preList = document.querySelectorAll('link[rel="preload"][as="image"][href*="media.games.dmm"]');
    for (const pre of preList) {
      const u = (pre.getAttribute("href") || "").split("?")[0];
      if (!u || /\/(banner\.|logo_)/i.test(u)) continue;
      if (/\/(200|400|icon)\./i.test(u)) {
        foundIcon = u;
        break;
      }
      if (!foundIcon) foundIcon = u;
    }
    if (!foundIcon) {
      const og = document.querySelector('meta[property="og:image"][content*="freegame/app/"]');
      if (og && og.getAttribute("content")) foundIcon = og.getAttribute("content").split("?")[0];
    }
    if (foundIcon) detailIconUrl = foundIcon;

    if (!detailBarEl || !detailBarEl.isConnected) {
      detailBarEl = document.createElement("div");
      detailBarEl.id = "ap-addbar";
      detailBarEl.style.cssText =
        "position:fixed;left:50%;top:10px;transform:translateX(-50%);z-index:2147483646;" +
        "display:flex;align-items:center;gap:10px;padding:8px 14px;border-radius:10px;" +
        "background:#172442;border:2px solid #5a87ff;color:#f0f4ff;box-shadow:0 6px 24px rgba(0,0,0,.78);" +
        'font:bold 13px/1.3 "Yu Gothic UI","Meiryo",sans-serif;visibility:visible!important';
      const label = document.createElement("span");
      label.id = "ap-detailbar-lbl";
      const addBtn = document.createElement("button");
      addBtn.id = "ap-detailbar-btn";
      addBtn.type = "button";
      addBtn.textContent = "＋ マイゲームに追加（アイコン自動取得）";
      addBtn.style.cssText =
        "padding:5px 12px;border:0;border-radius:6px;background:#3b6cff;color:#fff;font:inherit;cursor:pointer";
      addBtn.onclick = () => {
        const curTitle = resolvePageTitle(true) || detailTitle;
        send({
          t: "quick_add_detail",
          id: detailId,
          host: detailHost,
          title: isPlaceholderTitle(curTitle) ? "" : curTitle,
          icon_url: detailIconUrl || "",
        });
        addBtn.textContent = "✓ 追加しました";
        addBtn.style.background = "#1d7a52";
      };
      const clsBtn = document.createElement("button");
      clsBtn.type = "button";
      clsBtn.textContent = "✕";
      clsBtn.style.cssText =
        "padding:4px 8px;border:1px solid #4d5d85;border-radius:6px;background:#253152;color:#cfd9f5;font:inherit;cursor:pointer";
      clsBtn.onclick = () => { detailBarDismissed = true; detailBarEl.remove(); detailBarEl = null; };
      detailBarEl.appendChild(label);
      detailBarEl.appendChild(addBtn);
      detailBarEl.appendChild(clsBtn);
      document.body.appendChild(detailBarEl);
    }
    const lbl = document.getElementById("ap-detailbar-lbl");
    if (lbl) lbl.textContent = `🎮 「${detailTitle || detailId}」をランチャーに追加`;
  };

  const apply = () => {
    if (!canRun() || !document.documentElement) return;
    syncKeyBar();
    if (isDmmBrowsePage) {
      syncDetailAddBar();
      return;
    }
    if (isExternalGame()) {
      extractExternalMeta();
      return;
    }
    if (!isDmmGamePage) return;

    extractGameMeta();
    syncAddBar();

    let foundNow = false;
    if (!target || !target.isConnected) {
      target = pick();
      if (target) {
        target.setAttribute("data-ap-game", "1");
        markKeepChain(target);
        foundNow = true;
      }
    } else if (cfg.hide_outer_dom && !target.hasAttribute("data-ap-keep")) {
      markKeepChain(target);
    }

    if (target) detectFrameSize(target);

    if (!styleEl) styleEl = document.createElement("style");
    if (!styleEl.isConnected)
      (document.head || document.documentElement).appendChild(styleEl);

    const active = lean && !!target;
    const want = active ? buildCss() : "";
    if (!active) gameBox = null;
    if (styleEl.textContent !== want) styleEl.textContent = want;
    if (active || !lean) dropBootMask();
    ensureMasks(active && cfg.no_clip_path && !cfg.gpu_capture);

    if (active) {
      syncOuterIframes();
      if (lastSentLean !== true || lastLeanTarget !== target) {
        lastSentLean = true;
        lastLeanTarget = target;
        try {
          target.contentWindow &&
            target.contentWindow.postMessage(
              {
                __dfpLean: true,
                __dfpKeepActive: cfg.keep_bg_active !== false,
                __dfpFpsLimit: Number(cfg.fps_limit) || 0,
                __dfpVolume: typeof cfg.session_vol === "number" ? cfg.session_vol : 1,
                __dfpFpsMonitor: !!(cfg.multi_view || cfg.fps_report),
              },
              "*",
            );
        } catch (e) {}
      }
      const gw = activeW();
      const gh = activeH();
      if (lastReportedW !== gw || lastReportedH !== gh) {
        lastReportedW = gw;
        lastReportedH = gh;
        send({ t: "size", w: gw, h: gh });
      }
      if (cfg.hide_outer_dom) {
        stopHeavyWatch();
        if (foundNow || !parentObserver) watchParentDetach();
      }
      if (foundNow && cfg.strip_outer_iframes) {
        if (delayedSweep) clearTimeout(delayedSweep);
        delayedSweep = setTimeout(() => {
          syncOuterIframes();
          setTimeout(syncOuterIframes, 5000);
          setTimeout(syncOuterIframes, 17000);
        }, 3000);
        if (!outerSweepInterval) {
          outerSweepInterval = setInterval(() => {
            if (lean && cfg.strip_outer_iframes && target && !document.hidden) syncOuterIframes();
          }, 30000);
        }
      }
    } else if (target) {
      syncOuterIframes();
      if (lastSentLean !== false || lastLeanTarget !== target) {
        lastSentLean = false;
        lastLeanTarget = target;
        try { target.contentWindow && target.contentWindow.postMessage({ __dfpLean: false }, "*"); } catch (e) {}
      }
    }
  };

  let lastFpsReportMs = 0;
  let lastAudioLevelMs = 0;
  window.__dfpMsgHub((ev) => {
    if (!isDmmGamePage) return;
    const d = ev && ev.data;
    if (!d || typeof d !== "object") return;
    if (d.__dfpTileClick) {
      if (cfg.multi_view) send({ t: "tile_focus" });
      return;
    }
    if (typeof d.__dfpAudioLevel === "number") {
      // v0.9 オートノーマライザー：子フレームの音量計の値を 1 秒に 1 回だけ送る
      const now = Date.now();
      if (now - lastAudioLevelMs >= 900) {
        lastAudioLevelMs = now;
        send({ t: "audio_level", rms: d.__dfpAudioLevel });
      }
      return;
    }
    if (typeof d.__dfpFpsReport === "number") {
      const now = Date.now();
      if ((cfg.multi_view || cfg.fps_report) && now - lastFpsReportMs >= 1600) {
        lastFpsReportMs = now;
        send({ t: "tile_fps", fps: d.__dfpFpsReport });
      }
      return;
    }
    if (!d.__dfpInnerBounds) return;
    const b = d.__dfpInnerBounds;
    if (typeof b.w !== "number" || typeof b.h !== "number") return;
    const nw = Math.round(b.w);
    const nh = Math.round(b.h);
    const ncx = b.cx ? 1 : 0;
    if (nw < 640 || nh < 400 || nw > 2560 || nh > 1440) return;
    // 真ん中寄せ（cx）でも、枠の幅を DMM が固定しているときは枠が縮まないので、実際の位置（rox）を使う
    const useRox = ncx && typeof b.rox === "number" && (target ? dmmFixedW >= 320 : false);
    const nox = Math.max(0, Math.round(useRox ? b.rox : (b.ox || 0)));
    const noy = Math.max(0, Math.round(b.oy || 0));
    if (target && dmmFixedW >= 320) {
      if (nox + nw > dmmFixedW + 260) return;
    }
    if (target && dmmFixedH >= 240) {
      if (noy + nh > dmmFixedH + 260) return;
    }
    if (dmmFixedW === 0 && lockedPctFrameW === 0 && !ncx && nox >= 4 && nox <= 24) {
      lockedPctFrameW = nw + nox * 2;
    }
    const prev = innerBounds;
    if (
      prev &&
      Math.abs(prev.w - nw) <= 2 &&
      Math.abs(prev.h - nh) <= 2 &&
      Math.abs(prev.ox - nox) <= 2 &&
      Math.abs(prev.oy - noy) <= 2 &&
      (prev.cx ? 1 : 0) === ncx
    ) {
      return;
    }
    innerBounds = { w: nw, h: nh, ox: nox, oy: noy, cx: ncx };
    apply();
  });

  let pending = false;
  const schedule = () => {
    if (pending) return;
    pending = true;
    if (cfg.no_clip_path) {
      requestAnimationFrame(() => {
        pending = false;
        apply();
      });
    } else {
      setTimeout(() => {
        pending = false;
        apply();
      }, 200);
    }
  };

  const startWatch = () => {
    if (!isDmmGamePage) return;
    if (!docObserver && document.documentElement) {
      docObserver = new MutationObserver(schedule);
      docObserver.observe(document.documentElement, {
        childList: true,
        subtree: true,
        attributes: true,
        attributeFilter: ["style", "width", "height", "src"],
      });
    }
    if (!pollTimer && (!target || !cfg.hide_outer_dom)) {
      pollTimer = setInterval(() => { if (!document.hidden) apply(); }, 2000);
    }
  };

  let headObserver = null;
  let metaWatchStarted = false;
  const startMetaWatch = () => {
    if (metaWatchStarted) return;
    metaWatchStarted = true;
    const tick = () => {
      if (isDmmBrowsePage) syncDetailAddBar();
      else if (isDmmGamePage) { extractGameMeta(); syncAddBar(); }
      else if (isExternalGame()) extractExternalMeta();
    };
    const attachHead = () => {
      if (headObserver || !document.head) return;
      headObserver = new MutationObserver(tick);
      headObserver.observe(document.head, { childList: true, subtree: true, characterData: true });
    };
    attachHead();
    for (const ms of [800, 2000, 4500, 8000, 12000]) {
      setTimeout(() => { attachHead(); tick(); }, ms);
    }
    if (isDmmBrowsePage) {
      setInterval(() => {
        if (!document.hidden && (location.pathname !== detailPath || isPlaceholderTitle(detailTitle))) syncDetailAddBar();
      }, 1500);
    }
  };

  window.addEventListener("pointerdown", () => {
    if (isExternalGame() && cfg.multi_view) send({ t: "tile_focus" });
  }, true);

  window.__apToggle = () => {
    if (!isDmmGamePage) return;
    lean = !lean;
    lastReportedW = lastReportedH = 0;
    apply();
    if (!lean || !cfg.hide_outer_dom) startWatch();
    send({ t: "mode", lean });
  };

  // v0.9 範囲選択（プライバシーマスク・OCR・画面アラート）。ゲーム画面に対する割合とページ上の位置を返す
  window.__apSelectRect = (mode) => {
    const old = document.getElementById("ap-select");
    if (old) old.remove();
    if (!document.body) return;
    const labels = {
      privacy: "隠したい範囲（名前・ID・石の数など）をドラッグで囲んでください",
      ocr: "読み取りたい文字の範囲をドラッグで囲んでください",
      alert: "変化を見張る範囲（周回完了の表示など）をドラッグで囲んでください",
      alert_image: "見本にする範囲（今の見た目を覚えます）をドラッグで囲んでください",
      crop: "拡大して見たい範囲（戦闘画面だけ・ステータス欄だけなど）をドラッグで囲んでください",
    };
    const ov = document.createElement("div");
    ov.id = "ap-select";
    ov.style.cssText = "position:fixed;inset:0;z-index:2147483647;cursor:crosshair;background:rgba(0,0,0,.28);visibility:visible";
    const tip = document.createElement("div");
    tip.textContent = (labels[mode] || "範囲を選んでください") + "（Esc で取り消し）";
    tip.style.cssText =
      "position:fixed;left:50%;top:14px;transform:translateX(-50%);padding:8px 14px;border-radius:8px;background:#1d2b55;border:1px solid #8fb3ff;color:#fff;font:bold 14px 'Yu Gothic UI',sans-serif;pointer-events:none";
    const box = document.createElement("div");
    box.style.cssText = "position:fixed;border:2px solid #ffd166;background:rgba(255,209,102,.18);display:none;pointer-events:none";
    ov.appendChild(tip);
    ov.appendChild(box);
    document.body.appendChild(ov);
    let sx = 0, sy = 0, drag = false;
    const onKey = (e) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        done();
      }
    };
    const done = () => {
      ov.remove();
      window.removeEventListener("keydown", onKey, true);
    };
    window.addEventListener("keydown", onKey, true);
    const rectOf = (e) => ({
      x: Math.min(sx, e.clientX),
      y: Math.min(sy, e.clientY),
      w: Math.abs(e.clientX - sx),
      h: Math.abs(e.clientY - sy),
    });
    const draw = (e) => {
      const r = rectOf(e);
      box.style.left = r.x + "px";
      box.style.top = r.y + "px";
      box.style.width = r.w + "px";
      box.style.height = r.h + "px";
    };
    ov.onpointerdown = (e) => {
      drag = true;
      sx = e.clientX;
      sy = e.clientY;
      try { ov.setPointerCapture(e.pointerId); } catch (err) {}
      box.style.display = "block";
      draw(e);
    };
    ov.onpointermove = (e) => {
      if (drag) draw(e);
    };
    ov.onpointerup = (e) => {
      if (!drag) return;
      drag = false;
      const r = rectOf(e);
      done();
      if (r.w < 6 || r.h < 6) return;
      let game = null;
      const g = document.querySelector("[data-ap-game]");
      if (g) {
        const fr = g.getBoundingClientRect();
        const sc = Number(cfg.scale_x) > 0.05 ? Number(cfg.scale_x) : (Number(cfg.scale) > 0.05 ? Number(cfg.scale) : 1);
        const scy = Number(cfg.scale_y) > 0.05 ? Number(cfg.scale_y) : sc;
        // 表示中のゲーム画面そのもの（余白・オフセットを除く）に対する割合にする
        const gx = fr.left + activeOx() * sc;
        const gy = fr.top + activeOy() * scy;
        const gw = activeW() * sc;
        const gh = activeH() * scy;
        if (gw > 8 && gh > 8) {
          const cl = (v) => Math.max(0, Math.min(1, v));
          const x0 = cl((r.x - gx) / gw);
          const y0 = cl((r.y - gy) / gh);
          const x1 = cl((r.x + r.w - gx) / gw);
          const y1 = cl((r.y + r.h - gy) / gh);
          if (x1 - x0 > 0.003 && y1 - y0 > 0.003) game = [x0, y0, x1 - x0, y1 - y0];
        }
      }
      send({ t: "rect_selected", mode, game, view: [r.x, r.y, r.w, r.h], vw: window.innerWidth, vh: window.innerHeight });
    };
  };

  window.__apPerf = (nextCfg) => {
    cfg = Object.assign(cfg, nextCfg || {});
    if (typeof cfg.keep_bg_active === "boolean" && window.__apSetKeepActive) {
      window.__apSetKeepActive(cfg.keep_bg_active);
    }
    if (typeof cfg.fps_limit === "number" && window.__apSetFpsLimit) {
      window.__apSetFpsLimit(cfg.fps_limit);
    }
    if (typeof cfg.session_vol === "number" && window.__apSetVolume) {
      window.__apSetVolume(cfg.session_vol);
    }
    if (window.__apSetFpsMonitor) {
      window.__apSetFpsMonitor(!!(cfg.multi_view || cfg.fps_report));
    }
    if (isDmmGamePage && !cfg.hide_outer_dom) startWatch();
    apply();
    syncKeyBar();
    syncAddBar();
  };
  // #22：本体からの設定は WebView2 の通知（chrome.webview の message）で届く。毎回 ExecuteScript で呼ばない
  try {
    if (window.top === window && window.chrome && window.chrome.webview) {
      window.chrome.webview.addEventListener("message", (ev) => {
        const d = ev && ev.data;
        if (d && typeof d === "object" && d.__apPerf && typeof d.__apPerf === "object") window.__apPerf(d.__apPerf);
      });
    }
  } catch (e) {}
