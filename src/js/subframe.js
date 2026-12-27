// DMM / FANZA ブラウザゲーム汎用プレイヤー用スクリプト（1/4: サブフレーム広告除去＆座標検出）
// アプリ同士の合図（__dfp で始まるキーのオブジェクト）はここで受けて、ゲームの message 受け取りには流さない。
// ゲームは受け取った message を JSON.parse するので、オブジェクトを渡すと "[object Object] is not valid JSON" で例外になっていた
(() => {
  if (window.__dfpMsgHub) return;
  const hs = [];
  Object.defineProperty(window, "__dfpMsgHub", { value: (h) => { hs.push(h); }, configurable: false });
  window.addEventListener(
    "message",
    (ev) => {
      const d = ev && ev.data;
      if (!d || typeof d !== "object" || Array.isArray(d)) return;
      let ours = false;
      try {
        for (const k of Object.keys(d)) {
          if (k.startsWith("__dfp")) { ours = true; break; }
        }
      } catch (e) {}
      if (!ours) return;
      ev.stopImmediatePropagation();
      for (const h of hs) {
        try { h(ev); } catch (e) {}
      }
    },
    true
  );
})();
// ---- 全フレーム共通：これから使うサーバーへ先につないでおく（通信の中身は変えない。接続の準備の待ちだけを減らす） ----
(() => {
  const connect = (origin, co) => {
    const put = () => {
      const p = document.head || document.documentElement;
      if (!p) return false;
      const l = document.createElement("link");
      l.rel = "preconnect";
      l.href = origin;
      if (co) l.crossOrigin = co;
      p.appendChild(l);
      // 入れた時点で接続が始まるので、ページの組み立ての邪魔にならないようすぐ外す
      setTimeout(() => l.remove(), 0);
      return true;
    };
    if (put()) return;
    const o = new MutationObserver(() => { if (put()) o.disconnect(); });
    o.observe(document, { childList: true });
  };
  try {
    if (window.top === window) {
      const m = /^play\.(games\.dmm\.(?:com|co\.jp))$/.exec(location.hostname);
      if (!m) return;
      // 外枠のページは、開いてよいかをこのサーバーへ 1 つずつ順番に聞いてからゲームの枠を作る
      connect("https://artemis." + m[1], "use-credentials");
      connect("https://artemis." + m[1], "anonymous");
      connect("https://web-api." + m[1], "use-credentials");
      connect("https://osapi.games.dmm.com");
      return;
    }
    if (location.protocol !== "https:") return;
    // ゲームの枠：前に開いたときに API を呼んだサーバー（最大 2 つ）を覚えておき、次は先につなぐ
    const KEY = "__dfp_preconnect";
    const ok = (o) => typeof o === "string" && /^https:\/\/[a-z0-9.-]+(:\d+)?$/.test(o) && o !== location.origin;
    let saved = "[]";
    try { saved = localStorage.getItem(KEY) || "[]"; } catch (e) { return; }
    let list = [];
    try { list = JSON.parse(saved); } catch (e) {}
    if (Array.isArray(list)) {
      for (const o of list.filter(ok).slice(0, 2)) {
        connect(o, "anonymous");
        connect(o, "use-credentials");
      }
    }
    setTimeout(() => {
      try {
        const found = [];
        for (const r of performance.getEntriesByType("resource")) {
          if (r.initiatorType !== "xmlhttprequest" && r.initiatorType !== "fetch") continue;
          const o = new URL(r.name).origin;
          if (ok(o) && !found.includes(o)) found.push(o);
          if (found.length >= 2) break;
        }
        const next = JSON.stringify(found);
        if (found.length && next !== saved) localStorage.setItem(KEY, next);
      } catch (e) {}
    }, 15000);
  } catch (e) {}
})();
(() => {
  const send = (o) => {
    try {
      window.chrome.webview.postMessage(JSON.stringify(o));
    } catch (e) {}
  };

  // ---- 全フレーム共通：文字の入力欄にカーソルがある間は、キーの割り当てを止めてもらう ----
  (() => {
    const editable = (el) => {
      if (!el) return false;
      if (el.isContentEditable) return true;
      const t = (el.tagName || "").toLowerCase();
      if (t === "textarea") return !el.readOnly && !el.disabled;
      if (t !== "input") return false;
      if (el.readOnly || el.disabled) return false;
      return !/^(button|checkbox|radio|range|color|file|image|reset|submit|hidden)$/i.test(el.type || "text");
    };
    const isTop = window.top === window;
    let last = null;
    const tell = (on) => {
      if (isTop) send({ t: "pad_typing", on });
      else try { window.top.postMessage({ __dfpTyping: on }, "*"); } catch (e) {}
    };
    const report = () => {
      let on = false;
      try { on = document.hasFocus() && editable(document.activeElement); } catch (e) {}
      if (on === last) return;
      last = on;
      tell(on);
    };
    const later = () => setTimeout(report, 0);
    window.addEventListener("focusin", report, true);
    window.addEventListener("focusout", later, true);
    window.addEventListener("blur", later);
    window.addEventListener("focus", later);
    if (isTop && window.__dfpMsgHub) {
      window.__dfpMsgHub((ev) => {
        const d = ev && ev.data;
        if (d && typeof d.__dfpTyping === "boolean") send({ t: "pad_typing", on: d.__dfpTyping });
      });
    }
  })();

  // ---- 全フレーム共通：非アクティブ時でもアニメーション・動画・進行を止めない制御（認証・決済は除外） ----
  (() => {
    const h = (location.hostname || "").toLowerCase();
    const isAuthOrPay = /(accounts\.dmm|recaptcha|google\.com|gstatic\.com|challenges\.cloudflare\.com|payment|point|checkout|(^|\.)(auth|oauth|login)\.)/i.test(h);
    const isLauncherDoc = !!(document.documentElement && document.documentElement.dataset && document.documentElement.dataset.dfpLauncher === "1");
    if (isAuthOrPay || isLauncherDoc) return;

    let keepActive = window.top === window
      ? !!(window.__apInitCfg ? window.__apInitCfg.keep_bg_active !== false : true)
      : true;

    const origHidden = Object.getOwnPropertyDescriptor(Document.prototype, "hidden");
    const origVis = Object.getOwnPropertyDescriptor(Document.prototype, "visibilityState");
    const origWkHidden = Object.getOwnPropertyDescriptor(Document.prototype, "webkitHidden");
    const origWkVis = Object.getOwnPropertyDescriptor(Document.prototype, "webkitVisibilityState");
    const origHasFocus = Document.prototype.hasFocus;

    const wrapBool = (orig, fake) => {
      try {
        Object.defineProperty(Document.prototype, orig.name, {
          configurable: true,
          get() {
            if (keepActive) return fake;
            return orig.desc && orig.desc.get ? orig.desc.get.call(this) : fake;
          },
        });
      } catch (e) {}
    };
    if (origHidden) wrapBool({ name: "hidden", desc: origHidden }, false);
    if (origVis) wrapBool({ name: "visibilityState", desc: origVis }, "visible");
    if (origWkHidden) wrapBool({ name: "webkitHidden", desc: origWkHidden }, false);
    if (origWkVis) wrapBool({ name: "webkitVisibilityState", desc: origWkVis }, "visible");
    if (typeof origHasFocus === "function") {
      try {
        Document.prototype.hasFocus = function () {
          if (keepActive) return true;
          return origHasFocus.call(this);
        };
      } catch (e) {}
    }

    const audioCtxRefs = [];
    // v0.9 オートノーマライザー用の音量計（ON のときだけ、既存の音量ノードに読むだけのノードを足す）
    let meterOn = false;
    let meterTimer = null;
    const ensureAnalyser = (ctx) => {
      if (!ctx || ctx.__dfpAnalyser || !ctx.__dfpMasterGain || typeof ctx.createAnalyser !== "function") return;
      try {
        const an = ctx.createAnalyser();
        an.fftSize = 1024;
        origNodeConnect.call(ctx.__dfpMasterGain, an);
        ctx.__dfpAnalyser = an;
        ctx.__dfpMeterBuf = new Float32Array(an.fftSize);
      } catch (e) {}
    };
    const meterTick = () => {
      let peakRms = 0;
      for (const ref of audioCtxRefs) {
        const ctx = ref && typeof ref.deref === "function" ? ref.deref() : ref;
        if (!ctx || ctx.state !== "running") continue;
        ensureAnalyser(ctx);
        const an = ctx.__dfpAnalyser;
        if (!an) continue;
        try {
          an.getFloatTimeDomainData(ctx.__dfpMeterBuf);
          let sum = 0;
          for (const x of ctx.__dfpMeterBuf) sum += x * x;
          peakRms = Math.max(peakRms, Math.sqrt(sum / ctx.__dfpMeterBuf.length));
        } catch (e) {}
      }
      if (peakRms > 0) {
        // 自動補正をかける前の大きさにして送る（補正が補正を呼ばないように）
        const raw = peakRms / Math.max(sessionVol, 0.02);
        try { window.top.postMessage({ __dfpAudioLevel: raw }, "*"); } catch (e) {}
      }
    };
    const applyAudioMeter = (on) => {
      meterOn = !!on;
      if (meterOn && !meterTimer) {
        meterTimer = setInterval(meterTick, 1000);
      } else if (!meterOn && meterTimer) {
        clearInterval(meterTimer);
        meterTimer = null;
      }
      for (const f of document.getElementsByTagName("iframe")) {
        try { f.contentWindow && f.contentWindow.postMessage({ __dfpAudioMeter: meterOn }, "*"); } catch (e) {}
      }
    };
    const origNodeConnect = typeof AudioNode !== "undefined" ? AudioNode.prototype.connect : null;
    if (origNodeConnect && !AudioNode.prototype.__dfpConnectHooked) {
      try {
        AudioNode.prototype.connect = function (dest, ...rest) {
          if (dest && this.context && dest === this.context.destination) {
            const mg = this.context.__dfpMasterGain;
            if (mg && this !== mg) {
              return origNodeConnect.call(this, mg, ...rest);
            }
          }
          return origNodeConnect.call(this, dest, ...rest);
        };
        AudioNode.prototype.__dfpConnectHooked = true;
      } catch (e) {}
    }

    let sessionVol = window.top === window
      ? Math.max(0, Math.min(1, Number(window.__apInitCfg && typeof window.__apInitCfg.session_vol === "number" ? window.__apInitCfg.session_vol : 1)))
      : 1;

    // 音を出す部品（audio / video）。ページに貼らずに new Audio() だけで鳴らすゲーム（アイギスなど）があり、
    // ページの中を探すだけでは見つからないので、音量を決めた・鳴らした時点で覚えておく
    const mediaRefs = [];
    const trackMedia = (m) => {
      if (!m || m.__dfpTracked) return;
      m.__dfpTracked = true;
      if (mediaRefs.length >= 256) {
        for (let i = mediaRefs.length - 1; i >= 0; i--) {
          if (mediaRefs[i].deref && !mediaRefs[i].deref()) mediaRefs.splice(i, 1);
        }
      }
      mediaRefs.push(typeof WeakRef === "function" ? new WeakRef(m) : m);
    };
    const origMediaVolDesc = typeof HTMLMediaElement !== "undefined"
      ? Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, "volume")
      : null;
    if (origMediaVolDesc && origMediaVolDesc.configurable && !HTMLMediaElement.prototype.__dfpVolHooked) {
      try {
        Object.defineProperty(HTMLMediaElement.prototype, "volume", {
          configurable: true,
          get() {
            if (typeof this.__dfpBaseVol === "number") return this.__dfpBaseVol;
            return origMediaVolDesc.get ? origMediaVolDesc.get.call(this) : 1;
          },
          set(v) {
            const base = Math.max(0, Math.min(1, Number(v)));
            trackMedia(this);
            this.__dfpBaseVol = Number.isFinite(base) ? base : 1;
            if (origMediaVolDesc.set) {
              origMediaVolDesc.set.call(this, Math.max(0, Math.min(1, this.__dfpBaseVol * sessionVol)));
            }
          },
        });
        HTMLMediaElement.prototype.__dfpVolHooked = true;
      } catch (e) {}
    }
    const applyMediaVol = (m) => {
      if (!origMediaVolDesc || !origMediaVolDesc.set) return;
      if (typeof m.__dfpBaseVol !== "number") {
        m.__dfpBaseVol = origMediaVolDesc.get ? origMediaVolDesc.get.call(m) : 1;
      }
      origMediaVolDesc.set.call(m, Math.max(0, Math.min(1, m.__dfpBaseVol * sessionVol)));
    };
    if (typeof HTMLMediaElement !== "undefined" && !HTMLMediaElement.prototype.__dfpPlayHooked) {
      try {
        const origPlay = HTMLMediaElement.prototype.play;
        HTMLMediaElement.prototype.play = function (...args) {
          try {
            trackMedia(this);
            if (sessionVol !== 1) applyMediaVol(this);
          } catch (e) {}
          return origPlay.apply(this, args);
        };
        HTMLMediaElement.prototype.__dfpPlayHooked = true;
      } catch (e) {}
      // autoplay の付いた audio / video は play() を呼ばずに鳴り始めるので、鳴り始めの知らせでも音量を合わせる
      document.addEventListener("play", (ev) => {
        const m = ev.target;
        if (!(m instanceof HTMLMediaElement)) return;
        trackMedia(m);
        if (sessionVol !== 1) applyMediaVol(m);
      }, true);
    }

    const hookAC = (key) => {
      const OrigAC = window[key];
      if (typeof OrigAC !== "function" || OrigAC.__dfpHooked) return;
      try {
        const Wrapped = function (...args) {
          const ctx = new OrigAC(...args);
          try {
            if (origNodeConnect && typeof ctx.createGain === "function") {
              const mg = ctx.createGain();
              mg.gain.value = sessionVol;
              origNodeConnect.call(mg, ctx.destination);
              ctx.__dfpMasterGain = mg;
            }
            if (typeof WeakRef === "function") audioCtxRefs.push(new WeakRef(ctx));
            else audioCtxRefs.push(ctx);
          } catch (e) {}
          return ctx;
        };
        Wrapped.prototype = OrigAC.prototype;
        Wrapped.__dfpHooked = true;
        window[key] = Wrapped;
      } catch (e) {}
    };
    hookAC("AudioContext");
    hookAC("webkitAudioContext");

    const syncSessionAudioGain = () => {
      for (let i = audioCtxRefs.length - 1; i >= 0; i--) {
        const ref = audioCtxRefs[i];
        const ctx = ref && typeof ref.deref === "function" ? ref.deref() : ref;
        if (!ctx) {
          audioCtxRefs.splice(i, 1);
          continue;
        }
        if (ctx.__dfpMasterGain && ctx.__dfpMasterGain.gain) {
          try { ctx.__dfpMasterGain.gain.value = sessionVol; } catch (e) {}
        }
      }
      for (let i = mediaRefs.length - 1; i >= 0; i--) {
        const ref = mediaRefs[i];
        const m = ref && typeof ref.deref === "function" ? ref.deref() : ref;
        if (!m) {
          mediaRefs.splice(i, 1);
          continue;
        }
        try { applyMediaVol(m); } catch (e) {}
      }
      if (document.querySelectorAll) {
        try {
          for (const m of document.querySelectorAll("audio,video")) applyMediaVol(m);
        } catch (e) {}
      }
    };

    const relaySessionVol = (v) => {
      for (const f of document.getElementsByTagName("iframe")) {
        try { f.contentWindow && f.contentWindow.postMessage({ __dfpVolume: v }, "*"); } catch (e) {}
      }
    };
    const applySessionVol = (v) => {
      const nv = Math.max(0, Math.min(1, Number(v)));
      if (!Number.isFinite(nv)) return;
      sessionVol = nv;
      syncSessionAudioGain();
      relaySessionVol(nv);
    };
    if (window.top === window) {
      window.__apSetVolume = applySessionVol;
      window.__apAudioMeter = applyAudioMeter;
    }

    const resumeMedia = (scanVideo) => {
      if (!keepActive) return;
      for (let i = audioCtxRefs.length - 1; i >= 0; i--) {
        const ref = audioCtxRefs[i];
        const ctx = ref && typeof ref.deref === "function" ? ref.deref() : ref;
        if (!ctx) {
          audioCtxRefs.splice(i, 1);
          continue;
        }
        if (ctx.state === "suspended" && typeof ctx.resume === "function") {
          try { ctx.resume().catch(() => {}); } catch (e) {}
        }
      }
      if (scanVideo && document.getElementsByTagName) {
        try {
          const vids = document.getElementsByTagName("video");
          for (let i = 0; i < vids.length; i++) {
            const v = vids[i];
            if (v && v.hasAttribute("autoplay") && v.paused && !v.ended && typeof v.play === "function") {
              v.play().catch(() => {});
            }
          }
        } catch (e) {}
      }
    };

    const relayKeepActive = (val) => {
      for (const f of document.getElementsByTagName("iframe")) {
        try { f.contentWindow && f.contentWindow.postMessage({ __dfpKeepActive: !!val }, "*"); } catch (e) {}
      }
    };
    const applyKeepActive = (val) => {
      keepActive = !!val;
      relayKeepActive(keepActive);
      if (keepActive) resumeMedia(true);
    };
    if (window.top === window) {
      window.__apSetKeepActive = applyKeepActive;
    }

    // 60FPS / 30FPS / 15FPS モード + Multi-View 用 FPS 計測（高リフレッシュレートモニタ対応）
    let targetFps = window.top === window
      ? (Number(window.__apInitCfg && window.__apInitCfg.fps_limit) || 0)
      : 0;
    let fpsMonitorOn = window.top === window
      ? !!(window.__apInitCfg && window.__apInitCfg.multi_view)
      : false;
    let fpsCount = 0;
    let fpsWindowStart = 0;
    const noteRenderedFrame = (ts) => {
      if (!fpsMonitorOn) return;
      if (!fpsWindowStart) fpsWindowStart = ts;
      fpsCount += 1;
      const dt = ts - fpsWindowStart;
      if (dt >= 2000) {
        const measured = Math.min(240, Math.max(0, Math.round((fpsCount * 1000) / dt)));
        fpsCount = 0;
        fpsWindowStart = ts;
        try {
          if (window.top !== window) {
            window.top.postMessage({ __dfpFpsReport: measured }, "*");
          } else {
            window.__dfpLastSelfFps = measured;
          }
        } catch (e) {}
      }
    };

    // ゲームが止まったときに原因を調べるための知らせ（ログに残すだけ。ゲームの動きは変えない）
    const tellDiag = (m) => {
      try {
        if (window.top === window) send(m);
        else window.top.postMessage({ __dfpDiag: m }, "*");
      } catch (e) {}
    };
    let errCount = 0;
    let errSince = 0;
    window.addEventListener("error", (ev) => {
      if (!ev || !ev.message) return;
      const now = Date.now();
      if (now - errSince > 60000) {
        errSince = now;
        errCount = 0;
      }
      if (++errCount > 5) return;
      let text = String(ev.message);
      try { if (ev.error && ev.error.stack) text += " | " + ev.error.stack; } catch (e) {}
      // アドレスの ? より後ろ（ログインの印が入ることがある）は残さない
      tellDiag({ t: "game_error", text: text.replace(/[?#][^\s:)]*/g, "").slice(0, 400) });
    });
    // 使えるメモリの上限が決まっているゲーム（古い Emscripten 製）だけ、使用量の数字を見る。書き換えはしない
    let memFixed = null;
    let memLast = "";
    setInterval(() => {
      try {
        const p = window.DYNAMICTOP_PTR;
        const h = window.HEAP32;
        if (typeof p !== "number" || !h || !h.length) return;
        if (memFixed === null) {
          const grow = window._emscripten_resize_heap;
          memFixed = typeof grow === "function" && /abortOnCannotGrowMemory/.test(Function.prototype.toString.call(grow));
        }
        if (!memFixed) return;
        const used = Math.round((h[p >> 2] >>> 0) / 1048576);
        const max = Math.round(h.byteLength / 1048576);
        const abort = window.ABORT === true;
        const key = used + "/" + max + "/" + abort;
        if (key === memLast) return;
        memLast = key;
        tellDiag({ t: "game_mem", used, max, abort });
      } catch (e) {}
    }, 15000);
    // ゲームの絵の取り直しと、通信の受け取りの記録。
    // ゲームによっては（千年戦争アイギスなど）、絵を1枚でも取り損ねると、やり直さずに画面の切り替えの途中で止まる。名前が決まった置き場の絵（GET）だけ、
    // 失敗をゲームに伝える前に取り直す。中身は見ない・変えない。POST（ゲームの操作）には触れない
    const netLog = [];
    const ASSET_RE = /^https:\/\/[a-z0-9]+\.cloudfront\.net\/[0-9a-f]{32,40}\/[0-9a-f]{32}(?:[?#]|$)/;
    const RETRY_MS = [500, 1500, 3000];
    // 返事も続きも来ないまま、これだけたったら待つのをやめて取り直す（ゲーム自身は60秒待つ）
    const STALL_MS = 12000;
    // ファイルの名前は、中身の MD5 と同じ。壊れた中身を渡すとゲームが黙って止まるので、渡す前に比べる
    const MD5_K = new Int32Array(64);
    for (let i = 0; i < 64; i++) MD5_K[i] = Math.floor(Math.abs(Math.sin(i + 1)) * 4294967296) | 0;
    const MD5_S = [7, 12, 17, 22, 5, 9, 14, 20, 4, 11, 16, 23, 6, 10, 15, 21];
    const md5 = (buf) => {
      const n = buf.byteLength;
      const full = n >>> 6;
      const tail = new Uint8Array(((n & 63) < 56 ? 1 : 2) * 64);
      tail.set(new Uint8Array(buf, full * 64));
      tail[n & 63] = 0x80;
      const tw = new Int32Array(tail.buffer);
      tw[tw.length - 2] = n << 3;
      tw[tw.length - 1] = n >>> 29;
      const st = new Int32Array([0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476]);
      const run = (w, blocks) => {
        let a0 = st[0], b0 = st[1], c0 = st[2], d0 = st[3];
        for (let k = 0; k < blocks; k++) {
          const at = k * 16;
          let a = a0, b = b0, c = c0, d = d0;
          for (let i = 0; i < 64; i++) {
            let f, g;
            if (i < 16) { f = (b & c) | (~b & d); g = i; }
            else if (i < 32) { f = (d & b) | (~d & c); g = (5 * i + 1) & 15; }
            else if (i < 48) { f = b ^ c ^ d; g = (3 * i + 5) & 15; }
            else { f = c ^ (b | ~d); g = (7 * i) & 15; }
            const x = (a + f + MD5_K[i] + w[at + g]) | 0;
            const r = MD5_S[((i >> 4) << 2) | (i & 3)];
            a = d; d = c; c = b;
            b = (b + ((x << r) | (x >>> (32 - r)))) | 0;
          }
          a0 = (a0 + a) | 0; b0 = (b0 + b) | 0; c0 = (c0 + c) | 0; d0 = (d0 + d) | 0;
        }
        st[0] = a0; st[1] = b0; st[2] = c0; st[3] = d0;
      };
      run(new Int32Array(buf, 0, full * 16), full);
      run(tw, tw.length / 16);
      let out = "";
      for (const x of new Uint8Array(st.buffer)) out += (x < 16 ? "0" : "") + x.toString(16);
      return out;
    };
    const broken = (o, body) => {
      if (!(body instanceof ArrayBuffer)) return false;
      if (body.byteLength === 0) return true;
      const sum = md5(body);
      // 取り直しても同じ中身なら、名前の付け方が違うだけの本物とみなす
      const real = sum === new URL(o.full).pathname.slice(-32) || sum === o.sum;
      o.sum = sum;
      return !real;
    };
    if (typeof XMLHttpRequest === "function" && !XMLHttpRequest.prototype.__dfpNetHooked) {
      const XP = XMLHttpRequest.prototype;
      const origOpen = XP.open;
      const origSend = XP.send;
      const origSetHeader = XP.setRequestHeader;
      const origAbort = XP.abort;
      const info = new WeakMap();
      try { Object.defineProperty(XP, "__dfpNetHooked", { value: true }); } catch (e) {}
      XP.open = function (method, url, ...rest) {
        try {
          const full = new URL(String(url), document.baseURI).href;
          // 使い回されたら、前の分の待ち（取り直し）はやめる
          const old = info.get(this);
          if (old) old.quit = true;
          info.set(this, {
            method: String(method).toUpperCase(), url, full, rest, headers: [], tries: 0, quit: false,
            async: rest.length === 0 || rest[0] !== false,
          });
        } catch (e) { info.delete(this); }
        return origOpen.call(this, method, url, ...rest);
      };
      XP.setRequestHeader = function (k, v) {
        const o = info.get(this);
        if (o) o.headers.push([k, v]);
        return origSetHeader.call(this, k, v);
      };
      XP.abort = function () {
        const o = info.get(this);
        if (o) {
          o.quit = true;
          if (o.at && !o.end) Object.assign(o, { end: Date.now(), status: 0, xhr: null });
        }
        return origAbort.call(this);
      };
      XP.send = function (body) {
        const o = info.get(this);
        if (!o || !o.async || !/\.cloudfront\.net$|^millennium-war\.net$/.test(new URL(o.full).hostname)) return origSend.call(this, body);
        o.at = Date.now();
        o.xhr = this;
        o.path = new URL(o.full).pathname.slice(-40);
        netLog.push(o);
        if (netLog.length > 40) netLog.shift();
        const cur = this.onreadystatechange;
        const h = (cur && cur.__dfpOrig) || cur;
        const done = () => {
          o.end = Date.now();
          o.status = this.status;
          o.size = this.response && this.response.byteLength ? this.response.byteLength : 0;
          o.xhr = null;
        };
        if (typeof h !== "function") {
          this.addEventListener("loadend", done, { once: true });
          return origSend.call(this, body);
        }
        const canRetry = o.method === "GET" && ASSET_RE.test(o.full);
        const again = (fresh) => {
          const { timeout, responseType } = this;
          origOpen.call(this, o.method, o.url, ...o.rest);
          this.timeout = timeout;
          this.responseType = responseType;
          for (const [k, v] of o.headers) origSetHeader.call(this, k, v);
          // 同じ場所のファイルだけ、手元の写しを使わずに取り直す
          if (fresh && new URL(o.full).origin === location.origin) origSetHeader.call(this, "Cache-Control", "no-cache");
          origSend.call(this, body);
          watch();
        };
        let stall = 0;
        const watch = () => {
          clearTimeout(stall);
          if (!canRetry || o.quit || o.tries >= RETRY_MS.length) return;
          stall = setTimeout(() => {
            if (o.quit || this.readyState === 4 || this.readyState === 0) return;
            o.tries += 1;
            tellDiag({ t: "image_retry", path: o.path, status: -1, n: o.tries });
            again(false);
          }, STALL_MS);
        };
        if (canRetry) this.addEventListener("progress", watch);
        const wrapped = (ev) => {
          if (this.readyState !== 4) return h.call(this, ev);
          clearTimeout(stall);
          let st = this.status;
          let bad = st === 0 || st === 404 || st === 408 || st === 429 || st >= 500;
          if (canRetry && st === 200 && !o.quit) {
            try { if (broken(o, this.response)) { bad = true; st = -2; } } catch (e) {}
          }
          if (canRetry && bad && !o.quit) {
            const last = o.tries >= RETRY_MS.length;
            tellDiag({ t: "image_retry", path: o.path, status: st, n: o.tries + 1, gave_up: last });
            if (!last) {
              const wait = RETRY_MS[o.tries];
              o.tries += 1;
              setTimeout(() => { if (!o.quit) again(st === -2 || st === 404); }, wait);
              return;
            }
          }
          done();
          try {
            return h.call(this, ev);
          } catch (e) {
            o.threw = true;
            throw e;
          }
        };
        wrapped.__dfpOrig = h;
        this.onreadystatechange = wrapped;
        watch();
        return origSend.call(this, body);
      };
    }
    // ---- ほかのゲーム共通：ファイル（絵・音・データ）の取得だけ、つながらない・返事が来ない・空だったときに取り直す ----
    // 起動の途中で1つ取り損ねると「読み込み中」のまま止まるゲームが多い。POST・/api/・DMM のページには触れない
    const FILE_RE = /\.(?:bundle|bytes|data|unityweb|unity3d|wasm|br|gz|bin|hash|atlas|skel|majset|json|png|jpe?g|webp|gif|mp3|ogg|wav|m4a|mp4|webm|ttf|woff2?)$|\/(?:\w*assets?|assetbundles?|resources)\//i;
    const DMM_RE = /(?:^|\.)dmm\.(?:com|co\.jp)$/;
    const FILE_STALL_MS = 20000;
    const fileUrl = (raw) => {
      if (String(raw) === "") return null;
      const u = new URL(String(raw), document.baseURI);
      if (!/^https?:$/.test(u.protocol) || DMM_RE.test(u.hostname) || /(?:^|\.)millennium-war\.net$/.test(u.hostname)) return null;
      if (/\/api\//i.test(u.pathname) || ASSET_RE.test(u.href) || !FILE_RE.test(u.pathname)) return null;
      return u;
    };
    const badStatus = (st) => st === 0 || st === 404 || st === 408 || st === 429 || st >= 500;
    const tellFile = (u, status, n) => tellDiag({ t: "image_retry", path: u.pathname.slice(-40), status, n });
    // 返事が来ない物を見切る時計。一度にたくさん頼むと、後ろの物は順番待ちで返事が遅い。それを止まったと間違えないよう、
    // 同じ相手から何か届いている間は待つ。後から頼んだ物に先に返事が来ているときだけ、長く待った所で見切る
    let lastNo = 0;
    const lines = new Map();
    const lineOf = (u, kind) => {
      const k = kind + u.host;
      if (!lines.has(k)) lines.set(k, { moved: 0, newest: 0 });
      return lines.get(k);
    };
    const arrived = (line, no) => {
      line.moved = Date.now();
      if (no > line.newest) line.newest = no;
    };
    const waitFor = (line, no, begun, fire) => {
      const from = Date.now();
      let id = 0;
      const look = () => {
        const quiet = Date.now() - line.moved;
        const passed = line.newest > no && Date.now() - from >= FILE_STALL_MS * 3;
        if (begun() || passed || quiet >= FILE_STALL_MS) fire();
        else id = setTimeout(look, FILE_STALL_MS - quiet);
      };
      id = setTimeout(look, FILE_STALL_MS);
      return () => clearTimeout(id);
    };
    // 取り直しても駄目だったファイル。ゲームが自分でやり直すとき、待ち時間を重ねない
    const TIRED_MS = 60000;
    const tired = new Map();
    const firstTries = (u) => (Date.now() - (tired.get(u.href) || -TIRED_MS) < TIRED_MS ? RETRY_MS.length : 0);
    // 「無い」が本当だったファイルの種類。無いのがふつうの物を探すゲームを、毎回待たせない
    const absent = new Map();
    const reallyAbsent = (u) => absent.get(kindOf(u)) > 1;
    const markAbsent = (u) => absent.set(kindOf(u), (absent.get(kindOf(u)) || 0) + 1);
    // 中身の頭だけを見て、ファイルではない物（エラーのページ・同じ値の並び）や、種類と合わない物を見つける。
    // 種類と合わないだけの物は、もう一度取って同じ頭なら本物とみなす（中身を暗号にしているゲームのため）
    const STALL = { stall: true };
    const realKinds = new Map();
    const kindOf = (u) => u.hostname + (/\.[a-z0-9]{2,8}$/i.exec(u.pathname) || [""])[0].toLowerCase();
    const markReal = (u) => realKinds.set(kindOf(u), (realKinds.get(kindOf(u)) || 0) + 1);
    const sigOf = (b) => String.fromCharCode.apply(null, b.subarray(0, 32));
    const oddHead = (u, b) => {
      if (b.length < 16) return false;
      const t = sigOf(b);
      const ext = (/\.([a-z0-9]{2,8})$/i.exec(u.pathname) || ["", ""])[1].toLowerCase();
      if (b.subarray(0, 32).every((x) => x === b[0])) return true;
      if (/^\s*<(?:!doctype|html|\?xml)/i.test(t)) return true;
      // ばらばらな値の並びは、暗号化や圧縮をした本物。毎回取り直すと通信が増えるので、そのまま通す
      const h = b.subarray(0, 32);
      if (new Set(h).size >= 22 && h.filter((x) => x > 127).length >= 6) return false;
      // 頭が違うのが本物だと2回分かった種類は、ここから先を見ない
      if (realKinds.get(kindOf(u)) > 1) return false;
      if (/^(?:bundle|bytes|unity3d|majset)$/.test(ext)) return !t.startsWith("Unity");
      if (ext === "json") return !/^(?:\u00ef\u00bb\u00bf)?\s*[[{"\d]/.test(t) && !t.startsWith("\u001f\u008b");
      return false;
    };
    // UnityFS の頭には、全体の大きさが書いてある
    const unitySize = (b) => {
      if (b.length < 64 || !sigOf(b).startsWith("UnityFS\0")) return 0;
      let p = 12;
      for (let n = 0; n < 2; n++) {
        while (p < 64 && b[p] !== 0) p++;
        p++;
      }
      if (p + 8 > b.length) return 0;
      const v = new DataView(b.buffer, b.byteOffset + p, 8);
      const size = v.getUint32(0) * 4294967296 + v.getUint32(4);
      return size > 0 && size < 4294967296 ? size : 0;
    };
    if (!DMM_RE.test(location.hostname) && /^https?:$/.test(location.protocol) && !window.__dfpFileRetry) {
      try { Object.defineProperty(window, "__dfpFileRetry", { value: true }); } catch (e) {}
      const origFetch = window.fetch;
      if (typeof origFetch === "function") {
        const pause = (ms) => new Promise((r) => setTimeout(r, ms));
        // 1つのファイルを受け取り終わるまでの面倒を見る。失敗した回数は、頭の返事と中身とで通して数える
        const openFile = (u, input, init, outer) => {
          const line = lineOf(u, "x");
          const f = { tries: firstTries(u), sig: null, ctl: null, line, dead: false, unlink() {} };
          const gone = () => f.dead || !!(outer && outer.aborted);
          f.twin = () => Object.assign(openFile(u, input, init, outer), { tries: f.tries, sig: f.sig, ctl: f.ctl });
          f.gone = gone;
          // 数えて待つ。もう取り直さないなら false
          f.again = async (status) => {
            if (gone()) return false;
            if (f.tries >= RETRY_MS.length) {
              tired.set(u.href, Date.now());
              return false;
            }
            tellFile(u, status, f.tries + 1);
            const ms = status === -1 || (status === -2 && !f.tries) ? 0 : RETRY_MS[f.tries];
            f.tries += 1;
            f.unlink();
            if (f.ctl) f.ctl.abort();
            if (ms) await pause(ms);
            return !gone();
          };
          f.get = async (fresh) => {
            for (;;) {
              const ctl = new AbortController();
              const quit = () => ctl.abort(outer.reason);
              f.ctl = ctl;
              if (gone()) quit();
              else if (outer) outer.addEventListener("abort", quit, { once: true });
              f.unlink = () => outer && outer.removeEventListener("abort", quit);
              let stalled = false;
              const no = ++lastNo;
              // 最後の1回は待ち時間を決めない（本当に遅いだけの回線で、取れるはずの物を切らない）
              const calm = f.tries >= RETRY_MS.length ? () => {} : waitFor(line, no, () => false, () => { stalled = true; ctl.abort(); });
              let status = 0;
              try {
                const res = await origFetch.call(window, input, { ...init, ...(fresh ? { cache: "reload" } : null), signal: ctl.signal });
                calm();
                arrived(line, no);
                const empty = res.status === 200 && res.headers.get("content-length") === "0";
                const twice = empty && f.sig === "";
                if (res.type === "opaque" || twice || !(badStatus(res.status) || empty)) return res;
                if (res.status === 404) {
                  if (f.no404) markAbsent(u);
                  if (f.no404 || reallyAbsent(u)) return res;
                  f.no404 = true;
                }
                status = empty ? -2 : res.status;
                if (empty) f.sig = "";
                fresh = true;
                if (!(await f.again(status))) return res;
              } catch (e) {
                calm();
                if (stalled) status = -1;
                if (!(await f.again(status))) throw e;
              }
            }
          };
          return f;
        };
        // 中身を読みながら確かめる流れ。途中で切れたら取り直し、もう渡した分を飛ばして続きから渡す
        const guardBody = (u, f, first, firstBody) => {
          let reader = null;
          let res = first;
          let src = firstBody;
          let sent = 0;
          let seen = 0;
          let want = 0;
          let mark = 0;
          let head = null;
          const mark1 = (r, k) => (r.headers.get(k) || "").replace(/^W\/|"|-\w+(?="$)/g, "");
          const same = (r) => ["etag", "last-modified"].every((k) => {
            const a = mark1(first, k);
            const b = mark1(r, k);
            return !a || !b || a === b;
          });
          const read = () => new Promise((ok, ng) => {
            const timer = f.tries >= RETRY_MS.length ? 0 : setTimeout(() => ng(STALL), FILE_STALL_MS);
            reader.read().then((r) => { clearTimeout(timer); f.line.moved = Date.now(); ok(r); }, (e) => { clearTimeout(timer); ng(e); });
          });
          return new ReadableStream({
            async pull(c) {
              for (;;) {
                let why = 0;
                let err = null;
                try {
                  if (!reader) reader = src.getReader();
                  const { done, value } = await read();
                  if (f.dead) return;
                  if (!done && seen === 0 && value.length) {
                    const sig = sigOf(value);
                    if (sent === 0) {
                      if (f.tries < RETRY_MS.length && f.sig !== sig && oddHead(u, value)) {
                        f.sig = sig;
                        why = -2;
                      } else {
                        if (f.sig === sig) markReal(u);
                        head = sig;
                        want = unitySize(value);
                      }
                    } else {
                      // 最初のひとかたまりの大きさは毎回違う。短い方に合わせて比べる
                      const n = Math.min(sig.length, head.length);
                      if (sig.slice(0, n) !== head.slice(0, n)) why = -2;
                    }
                  }
                  if (!why && done) {
                    const none = seen === 0 && f.sig !== "";
                    // 2回とも同じ所で終わるなら、頭の数字の方が特別な作り（そのまま渡す）
                    if (!none && seen >= sent && (seen >= want || f.endAt === seen)) {
                      f.unlink();
                      return c.close();
                    }
                    if (none) f.sig = "";
                    f.endAt = seen;
                    why = -2;
                  }
                  if (!why) {
                    const skip = Math.max(0, sent - seen);
                    seen += value.length;
                    if (value.length <= skip) continue;
                    sent = seen;
                    // 十分に進んだら、失敗の回数を数え直す（大きいファイルが何度も切れる回線のため）
                    if (f.tries && sent - mark > 2097152) f.tries = 0;
                    return c.enqueue(skip ? value.subarray(skip) : value);
                  }
                } catch (e) {
                  err = e;
                  why = e === STALL ? -1 : 0;
                }
                if (!(await f.again(why))) {
                  if (f.dead) return;
                  if (why === -2 && sent === 0 && !f.gone()) return c.close();
                  return c.error(err === STALL || !err ? new TypeError("Failed to fetch") : err);
                }
                try {
                  mark = sent;
                  seen = 0;
                  reader = null;
                  res = await f.get(true);
                  if (f.dead) return void (res.body && res.body.cancel().catch(() => {}));
                  if (res.status !== 200 || !res.body || (sent && !same(res))) return c.error(new TypeError("Failed to fetch"));
                  src = res.body;
                } catch (e) {
                  return c.error(e);
                }
              }
            },
            cancel(r) {
              f.dead = true;
              f.unlink();
              return reader ? reader.cancel(r) : src.cancel(r);
            },
          }, { highWaterMark: 0 });
        };
        const nativeBody = Object.getOwnPropertyDescriptor(Response.prototype, "body");
        const nativeClone = Response.prototype.clone;
        const dress = (u, f, res) => {
          // 返事そのもの（住所・見出し・WebAssembly の組み立て）は元のまま。中身の読み口だけを差し替える
          let real = nativeBody.get.call(res);
          let body = null;
          const open = () => body || (body = guardBody(u, f, res, real));
          const all = () => new Response(open(), { headers: { "content-type": res.headers.get("content-type") || "" } });
          const own = { body: { get: open }, bodyUsed: { get: () => (body ? body.locked : Object.getOwnPropertyDescriptor(Response.prototype, "bodyUsed").get.call(res)) } };
          for (const k of ["arrayBuffer", "blob", "json", "text", "bytes"]) {
            if (typeof Response.prototype[k] === "function") own[k] = { value: async () => all()[k]() };
          }
          // 複製すると中身の口が作り直される。両方とも、新しい口を見守る
          own.clone = { value: () => {
            if (body && !body.locked) {
              const [a, b] = body.tee();
              body = a;
              return new Response(b, { status: res.status, statusText: res.statusText, headers: res.headers });
            }
            if (body) throw new TypeError("Response body is already used");
            const copy = nativeClone.call(res);
            real = nativeBody.get.call(res);
            return dress(u, f.twin(), copy);
          } };
          try { Object.defineProperties(res, own); } catch (e) {}
          return res;
        };
        const retryFetch = async (u, input, init, outer) => {
          const f = openFile(u, input, init, outer);
          const res = await f.get(false);
          return res.status !== 200 || res.type === "opaque" || !res.body ? res : dress(u, f, res);
        };
        const isReqLike = (x) => typeof Request === "function" && x instanceof Request;
        window.fetch = function (input, init) {
          try {
            const isReq = isReqLike(input);
            const method = String((init && init.method) || (isReq && input.method) || "GET").toUpperCase();
            const u = method === "GET" && !(isReqLike(init)) ? fileUrl(isReq ? input.url : input) : null;
            if (u) return retryFetch(u, input, init, (init && init.signal) || (isReq && input.signal) || null);
          } catch (e) {}
          return origFetch.apply(this, arguments);
        };
      }

      const XP = XMLHttpRequest.prototype;
      const xOpen = XP.open;
      const xSend = XP.send;
      const xHeader = XP.setRequestHeader;
      const xAbort = XP.abort;
      const files = new WeakMap();
      const EVS = ["readystatechange", "load", "error", "timeout", "loadend"];
      const reload = typeof origFetch === "function" && ((url, headers, cred) => {
        const ctl = new AbortController();
        const t = setTimeout(() => ctl.abort(), FILE_STALL_MS);
        return origFetch.call(window, url, { cache: "reload", headers, credentials: cred ? "include" : "same-origin", signal: ctl.signal })
          .then((r) => r.arrayBuffer()).catch(() => {}).then(() => clearTimeout(t));
      });
      // XMLHttpRequest の知らせは、付けた順に届く。ゲームより先に受けるため、作った直後に付ける
      const onAny = (ev) => {
        const o = files.get(ev.currentTarget);
        if (o && o.onEv) o.onEv(ev);
      };
      const onMore = (ev) => {
        const o = files.get(ev.currentTarget);
        if (o && o.watch) o.watch();
      };
      window.XMLHttpRequest = new Proxy(window.XMLHttpRequest, {
        construct(t, args, nt) {
          const x = Reflect.construct(t, args, nt);
          for (const k of EVS) x.addEventListener(k, onAny);
          x.addEventListener("progress", onMore);
          return x;
        },
      });
      XP.open = function (method, url, ...rest) {
        const old = files.get(this);
        if (old) old.stop();
        files.delete(this);
        try {
          const u = String(method).toUpperCase() === "GET" && rest[0] !== false ? fileUrl(url) : null;
          if (u) files.set(this, { u, args: [method, url, ...rest], headers: [], tries: firstTries(u), hold: false, waiting: false, stop() {} });
        } catch (e) {}
        return xOpen.call(this, method, url, ...rest);
      };
      XP.setRequestHeader = function (k, v) {
        const o = files.get(this);
        if (o) o.headers.push([k, v]);
        return xHeader.call(this, k, v);
      };
      XP.abort = function () {
        const o = files.get(this);
        const waiting = !!o && o.waiting;
        if (o) o.stop();
        const r = xAbort.call(this);
        // 取り直しを待っている間はブラウザから見ると通信中ではなく、中止の知らせが出ない。代わりに出す
        if (waiting) for (const k of ["abort", "loadend"]) this.dispatchEvent(new ProgressEvent(k));
        return r;
      };
      XP.send = function (body) {
        const o = files.get(this);
        if (!o) return xSend.call(this, body);
        const line = lineOf(o.u, "x");
        let timer = 0;
        let no = 0;
        let calm = () => {};
        const again = (fresh) => {
          const { timeout, responseType, withCredentials } = this;
          o.hold = true;
          o.waiting = false;
          xOpen.apply(this, o.args);
          this.timeout = timeout;
          this.responseType = responseType;
          this.withCredentials = withCredentials;
          for (const [k, v] of o.headers) xHeader.call(this, k, v);
          // 別の場所のファイルに見出しを足すと、許しを聞く通信が増えて断られることがある。同じ場所のときだけ足す
          if (fresh && o.u.origin === location.origin) xHeader.call(this, "Cache-Control", "no-cache");
          o.hold = false;
          no = ++lastNo;
          xSend.call(this, body);
          watch();
        };
        const watch = () => {
          calm();
          if (o.tries >= RETRY_MS.length) return;
          calm = waitFor(line, no, () => this.readyState >= 2, () => {
            if (this.readyState === 0 || this.readyState === 4) return;
            o.tries += 1;
            tellFile(o.u, -1, o.tries);
            again(false);
          });
        };
        o.onEv = (ev) => {
          if (o.hold) return ev.stopImmediatePropagation();
          if (ev.type !== "readystatechange") return;
          let st = this.readyState >= 2 ? this.status : 0;
          if (st) arrived(line, no);
          if (this.readyState === 2) watch();
          if (this.readyState !== 4) return;
          calm();
          let fresh = st === 404;
          if (st === 200) {
            const b = this.response instanceof ArrayBuffer ? new Uint8Array(this.response)
              : this.responseType === "" || this.responseType === "text" ? Uint8Array.from(this.responseText.slice(0, 32), (c) => c.charCodeAt(0) & 255) : null;
            // 頭に書いてある長さより短い（途中で切れた物が「成功」で届いた）
            const cut = !!b && unitySize(b) > b.length;
            const sig = b && (cut ? "cut:" + b.length : sigOf(b));
            if (b && (b.length === 0 || cut || oddHead(o.u, b))) {
              if (o.sig === sig) { if (sig && !cut) markReal(o.u); }
              else { o.sig = sig; st = -2; fresh = true; }
            }
          }
          if (!(st === -2 || badStatus(st))) return;
          if (st === 404) {
            if (o.no404) markAbsent(o.u);
            if (o.no404 || reallyAbsent(o.u)) return;
            o.no404 = true;
          }
          if (o.tries >= RETRY_MS.length) return void tired.set(o.u.href, Date.now());
          // ゲームには失敗を伝えずに待つ（続けて来る error・loadend も止める）
          o.hold = o.waiting = true;
          ev.stopImmediatePropagation();
          const wait = RETRY_MS[o.tries];
          o.tries += 1;
          tellFile(o.u, st, o.tries);
          timer = setTimeout(async () => {
            // 別の場所のファイルは、PC に保存された壊れた物がまた返ることがある。先に取り直して入れ替える
            if (fresh && o.u.origin !== location.origin && reload) {
              await reload(o.u.href, o.headers, this.withCredentials);
              if (!o.onEv) return;
            }
            again(fresh);
          }, wait);
        };
        o.stop = () => {
          clearTimeout(timer);
          calm();
          o.hold = o.waiting = false;
          o.onEv = o.watch = null;
        };
        o.watch = () => {
          line.moved = Date.now();
          watch();
        };
        no = ++lastNo;
        watch();
        return xSend.call(this, body);
      };

      const srcDesc = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, "src");
      if (srcDesc && srcDesc.set) {
        const pics = new WeakMap();
        const IMG_MS = [500, 1500];
        const setSrc = (el, o, url = o.url) => {
          o.calm();
          o.no = ++lastNo;
          srcDesc.set.call(el, url);
          if (o.tries < IMG_MS.length) {
            o.calm = waitFor(lineOf(o.u, "i"), o.no, () => false, () => {
              if (el.complete || el.loading === "lazy") return;
              o.tries += 1;
              tellFile(o.u, -1, o.tries);
              // 同じ場所を入れ直すだけでは、返事の来ない通信がそのまま使い回される。後ろに印を付けて別の通信にする
              setSrc(el, o, o.u.search ? o.url : o.u.origin + o.u.pathname + "?r=" + o.tries);
            });
          }
        };
        const onPic = (ev) => {
          const el = ev.currentTarget;
          const o = pics.get(el);
          if (!o || !o.u) return;
          o.calm();
          arrived(lineOf(o.u, "i"), o.no);
          if (ev.type === "load") return;
          if (o.tries >= IMG_MS.length) return void tired.set(o.u.href, Date.now());
          ev.stopImmediatePropagation();
          const wait = IMG_MS[o.tries];
          o.tries += 1;
          tellFile(o.u, 0, o.tries);
          o.timer = setTimeout(() => setSrc(el, o), wait);
        };
        Object.defineProperty(HTMLImageElement.prototype, "src", {
          ...srcDesc,
          set(v) {
            let u = null;
            try { u = fileUrl(v); } catch (e) {}
            let o = pics.get(this);
            if (!u && !o) return srcDesc.set.call(this, v);
            if (!o) {
              o = { timer: 0, calm() {} };
              pics.set(this, o);
              this.addEventListener("load", onPic, true);
              this.addEventListener("error", onPic, true);
            }
            clearTimeout(o.timer);
            o.calm();
            o.u = u;
            o.url = v;
            o.tries = u && firstTries(u) ? IMG_MS.length : 0;
            if (u) setSrc(this, o);
            else srcDesc.set.call(this, v);
          },
        });
      }
    }
    // F8 を押したとき、ゲームから見た通信の様子を返す（場所の名前・結果・大きさだけ。中身は残さない）
    const reportNet = () => {
      if (netLog.length === 0) return;
      const now = Date.now();
      const line = (o) => ({
        p: o.path, m: o.method, st: o.end ? o.status : -1, rs: o.xhr ? o.xhr.readyState : 4, kb: Math.round((o.size || 0) / 1024),
        ago: Math.round((now - (o.end || o.at)) / 100) / 10, tries: o.tries, threw: o.threw === true,
      });
      let held = [];
      let frame = -1;
      // ゲームがまだ片付けていない受け取り口（読むだけ）
      try { held = Object.entries(window._xhrs || {}).slice(0, 10).map(([i, x]) => `${String(i).slice(0, 8)}:${x.readyState}:${x.status}`); } catch (e) {}
      try { frame = window.Browser.mainLoop.currentFrameNumber | 0; } catch (e) {}
      tellDiag({
        t: "game_net", open: netLog.filter((o) => !o.end).slice(0, 12).map(line), last: netLog.slice(-12).map(line), held, frame,
      });
    };
    const askNet = () => {
      reportNet();
      for (const f of document.getElementsByTagName("iframe")) {
        try { f.contentWindow && f.contentWindow.postMessage({ __dfpAskNet: true }, "*"); } catch (e) {}
      }
    };
    if (window.top === window) window.__apAskNet = askNet;
    if (window.top === window && window.__dfpMsgHub) {
      window.__dfpMsgHub((ev) => {
        const m = ev && ev.data && ev.data.__dfpDiag;
        if (!m || typeof m !== "object") return;
        if (m.t === "game_error") send({ t: "game_error", text: String(m.text).slice(0, 400) });
        else if (m.t === "game_mem") send({ t: "game_mem", used: Number(m.used) || 0, max: Number(m.max) || 0, abort: m.abort === true });
        else if (m.t === "image_retry") send({ t: "image_retry", path: String(m.path).slice(0, 60), status: Number(m.status) || 0, n: Number(m.n) || 0, gave_up: m.gave_up === true });
        else if (m.t === "game_net") send({ t: "game_net", open: m.open, last: m.last, held: m.held, frame: Number(m.frame) });
      });
    }

    const origRAF = window.requestAnimationFrame;
    const origCAF = window.cancelAnimationFrame;
    if (typeof origRAF === "function" && typeof origCAF === "function") {
      let nextRafId = 1;
      let rafBatchScheduled = false;
      let rafAccumLast = 0;
      const rafCallbacks = new Map();
      const pendingCancels = new Set();
      const flushRaf = (ts) => {
        rafBatchScheduled = false;
        if (rafCallbacks.size === 0) return;
        const fps = targetFps;
        if (fps > 0) {
          const step = 1000 / fps;
          if (!rafAccumLast) rafAccumLast = ts;
          const elapsed = ts - rafAccumLast;
          if (elapsed + 1.5 < step) {
            rafBatchScheduled = true;
            origRAF.call(window, flushRaf);
            return;
          }
          rafAccumLast = elapsed > step * 3 ? ts : rafAccumLast + step;
        }
        noteRenderedFrame(ts);
        const batch = Array.from(rafCallbacks.entries());
        rafCallbacks.clear();
        for (const [vid, cb] of batch) {
          if (pendingCancels.delete(vid)) continue;
          // エラーは握りつぶさず、ふつうのページと同じように知らせる（隠すと、ゲームが止まった理由が分からない）
          try { cb(ts); } catch (e) {
            if (typeof window.reportError === "function") window.reportError(e);
            else setTimeout(() => { throw e; }, 0);
          }
        }
      };
      window.requestAnimationFrame = function (cb) {
        if (targetFps <= 0 && !fpsMonitorOn) return origRAF.call(window, cb);
        const vid = nextRafId++;
        rafCallbacks.set(vid, cb);
        if (!rafBatchScheduled) {
          rafBatchScheduled = true;
          origRAF.call(window, flushRaf);
        }
        return -vid;
      };
      window.cancelAnimationFrame = function (id) {
        if (typeof id === "number" && id < 0) {
          const vid = -id;
          rafCallbacks.delete(vid);
          pendingCancels.add(vid);
          return;
        }
        return origCAF.call(window, id);
      };
    }
    const relayFpsLimit = (fps) => {
      for (const f of document.getElementsByTagName("iframe")) {
        try { f.contentWindow && f.contentWindow.postMessage({ __dfpFpsLimit: fps }, "*"); } catch (e) {}
      }
    };
    const applyFpsLimit = (val) => {
      const n = Number(val) || 0;
      targetFps = n > 0 ? n : 0;
      relayFpsLimit(targetFps);
    };
    const relayFpsMonitor = (on) => {
      for (const f of document.getElementsByTagName("iframe")) {
        try { f.contentWindow && f.contentWindow.postMessage({ __dfpFpsMonitor: !!on }, "*"); } catch (e) {}
      }
    };
    const applyFpsMonitor = (on) => {
      const next = !!on;
      if (fpsMonitorOn !== next) {
        fpsMonitorOn = next;
        fpsCount = 0;
        fpsWindowStart = 0;
      }
      relayFpsMonitor(next);
    };
    if (window.top === window) {
      window.__apSetFpsLimit = applyFpsLimit;
      window.__apSetFpsMonitor = applyFpsMonitor;
    }

    // クロスオリジン iframe 内クリックでも Multi-View のアクティブタイルを追従させる
    if (window.top !== window) {
      let lastClickRelay = 0;
      window.addEventListener("pointerdown", () => {
        const now = Date.now();
        if (now - lastClickRelay < 250) return;
        lastClickRelay = now;
        try { window.top.postMessage({ __dfpTileClick: 1 }, "*"); } catch (e) {}
      }, { passive: true });
    }

    window.__dfpMsgHub((ev) => {
      const d = ev && ev.data;
      if (!d || typeof d !== "object") return;
      if (typeof d.__dfpKeepActive === "boolean") {
        applyKeepActive(d.__dfpKeepActive);
      }
      if (typeof d.__dfpFpsLimit === "number") {
        applyFpsLimit(d.__dfpFpsLimit);
      }
      if (typeof d.__dfpVolume === "number") {
        applySessionVol(d.__dfpVolume);
      }
      if (typeof d.__dfpFpsMonitor === "boolean") {
        applyFpsMonitor(d.__dfpFpsMonitor);
      }
      if (typeof d.__dfpAudioMeter === "boolean" && d.__dfpAudioMeter !== meterOn) {
        applyAudioMeter(d.__dfpAudioMeter);
      }
      if (d.__dfpAskNet === true && window.top !== window) askNet();
      if (d.__dfpAskState === true && ev.source && ev.source !== window) {
        try {
          ev.source.postMessage(
            { __dfpKeepActive: keepActive, __dfpFpsLimit: targetFps, __dfpVolume: sessionVol, __dfpFpsMonitor: fpsMonitorOn, __dfpAudioMeter: meterOn },
            "*",
          );
        } catch (e) {}
      }
    });
    // 後からできた枠は、本体が送った音量や FPS 上限を受け取れていない。枠の側から親に今の値を聞く
    // （これが無いと、音量を下げてあってもゲームを開き直すと 100% で鳴る）
    if (window.top !== window) {
      try { window.parent.postMessage({ __dfpAskState: true }, "*"); } catch (e) {}
    }


    const stopFocusLoss = (ev) => {
      if (!keepActive) return;
      if (ev.type === "blur" && ev.target !== window) return;
      ev.stopImmediatePropagation();
      if (audioCtxRefs.length > 0) resumeMedia(false);
    };
    window.addEventListener("blur", stopFocusLoss, true);
    window.addEventListener("pagehide", stopFocusLoss, true);
    document.addEventListener("visibilitychange", stopFocusLoss, true);
    document.addEventListener("webkitvisibilitychange", stopFocusLoss, true);
    setInterval(() => {
      if (!keepActive) return;
      const hasVid = document.getElementsByTagName && document.getElementsByTagName("video").length > 0;
      if (audioCtxRefs.length > 0 || hasVid) resumeMedia(hasVid);
    }, 10000);
  })();

  // ---- サブフレーム（#game_frame 直下の osapi.dmm.com 等）内のはみ出し広告除去 & ゲーム本体位置検出 ----
  if (window.top !== window) {
    const h = (location.hostname || "").toLowerCase();
    // ログイン・決済・認証フレームには一切触れない（ゲーム本体の CDN ドメインは除外しない）
    if (/(accounts\.dmm|recaptcha|google\.com|gstatic\.com|challenges\.cloudflare\.com|payment|point|checkout|(^|\.)(auth|oauth|login)\.)/i.test(h)) {
      return;
    }

    // 2階層目フレーム（Unity WebGL 等）はゲーム本体の DOM に一切触らず、
    // スクロールバー抑止（html/body の overflow:hidden のみ）と読み取り専用の canvas 位置通知を行う
    if (window.parent !== window.top) {
      if (window.parent && window.parent.parent === window.top) {
        let lastChildSig = "";
        let lastChildBounds = null;
        const childRelayed = new Map();
        let pendingChildSig = "";
        let pendingChildTimer = null;
        let childLean = true;
        let childStyle = null;
        // ゲーム画面（canvas）が枠の端から少しずれて置かれているとき（例：アイギスは左に 5px）、
        // 拡大時の端数で下の白い背景が細い線として見えるので、背景を黒にする（canvas の中身には触らない）
        let childDarkBg = false;
        const syncChildNoScroll = () => {
          if (!document.documentElement) return;
          if (childLean) {
            if (!childStyle) {
              childStyle = document.createElement("style");
              childStyle.id = "dfp-child-noscroll";
              (document.head || document.documentElement).appendChild(childStyle);
            }
            const css = childDarkBg
              ? "html,body{overflow:hidden!important;background:#000!important}"
              : "html,body{overflow:hidden!important}";
            if (childStyle.textContent !== css) childStyle.textContent = css;
            if ((window.scrollY || 0) !== 0 || (window.scrollX || 0) !== 0) {
              try { window.scrollTo(0, 0); } catch (e) {}
            }
          } else if (childStyle && childStyle.textContent !== "") {
            childStyle.textContent = "";
          }
        };
        const commitChildBounds = (w, h2, ox, oy, cx) => {
          const sig = `${w}x${h2}+${ox},${oy}:${cx}`;
          if (sig === lastChildSig) return;
          lastChildSig = sig;
          lastChildBounds = { w, h: h2, ox, oy, cx };
          try {
            window.parent.postMessage({ __dfpChildBounds: { w, h: h2, ox, oy, cx } }, "*");
          } catch (e) {}
        };
        const sendChildCanvasBounds = (force = false) => {
          syncChildNoScroll();
          let best = null;
          let bestArea = 0;
          for (const c of document.getElementsByTagName("canvas")) {
            const r = c.getBoundingClientRect();
            const w = Math.round(r.width);
            const h2 = Math.round(r.height);
            if (w < 480 || h2 < 320) continue;
            const asp = w / h2;
            if (asp < 1.0 || asp > 2.6) continue;
            if (w * h2 > bestArea) {
              bestArea = w * h2;
              best = r;
            }
          }
          if (!best) {
            // 自分の中に canvas が無いときは、さらに奥の iframe から届いた位置を使う（入れ子の深いゲーム）
            for (const [win, v] of childRelayed) {
              if (!v.el.isConnected) { childRelayed.delete(win); continue; }
              const fr = v.el.getBoundingClientRect();
              const w = Math.round(v.b.w);
              const h2 = Math.round(v.b.h);
              if (w < 480 || h2 < 320) continue;
              const asp = w / h2;
              if (asp < 1.0 || asp > 2.6) continue;
              if (w * h2 > bestArea) {
                bestArea = w * h2;
                best = { left: fr.left + v.b.ox, top: fr.top + v.b.oy, width: w, height: h2 };
              }
            }
          }
          if (!best) return;
          const w = Math.round(best.width);
          const h2 = Math.round(best.height);
          const ox = Math.max(0, Math.round(best.left + (window.scrollX || 0)));
          const oy = Math.max(0, Math.round(best.top + (window.scrollY || 0)));
          if (!childDarkBg && (ox > 0 || oy > 0)) {
            childDarkBg = true;
            syncChildNoScroll();
          }
          const vw = Math.round(window.innerWidth || 0);
          const rightGap = Math.max(0, vw - (ox + w));
          const cx = ox > 24 && vw > w + 48 && Math.abs(rightGap - ox) <= 24 ? 1 : 0;
          const sig = `${w}x${h2}+${ox},${oy}:${cx}`;
          if (!force && sig === lastChildSig) {
            pendingChildSig = "";
            if (pendingChildTimer) { clearTimeout(pendingChildTimer); pendingChildTimer = null; }
            return;
          }
          if (!force && lastChildBounds) {
            const dw = Math.abs(w - lastChildBounds.w);
            const dh = Math.abs(h2 - lastChildBounds.h);
            const dox = Math.abs(ox - lastChildBounds.ox);
            const doy = Math.abs(oy - lastChildBounds.oy);
            if (dw <= 2 && dh <= 2 && dox <= 2 && doy <= 2 && cx === lastChildBounds.cx) {
              return;
            }
            if (pendingChildSig !== sig) {
              pendingChildSig = sig;
              if (pendingChildTimer) clearTimeout(pendingChildTimer);
              pendingChildTimer = setTimeout(() => {
                pendingChildTimer = null;
                sendChildCanvasBounds(false);
              }, 300);
              return;
            }
            pendingChildSig = "";
            if (pendingChildTimer) { clearTimeout(pendingChildTimer); pendingChildTimer = null; }
          }
          commitChildBounds(w, h2, ox, oy, cx);
        };
        window.__dfpMsgHub((ev) => {
          const d = ev && ev.data;
          if (d && typeof d === "object" && typeof d.__dfpLean === "boolean") {
            if (d.__dfpLean === childLean) return;
            childLean = d.__dfpLean;
            syncChildNoScroll();
            if (childLean) sendChildCanvasBounds(true);
          } else if (d && typeof d === "object" && d.__dfpChildBounds && typeof d.__dfpChildBounds.w === "number") {
            for (const f of document.getElementsByTagName("iframe")) {
              if (f.contentWindow === ev.source) {
                childRelayed.set(ev.source, { el: f, b: d.__dfpChildBounds });
                sendChildCanvasBounds(false);
                break;
              }
            }
          }
        });
        let childResizeTimer = null;
        const startChildReport = () => {
          sendChildCanvasBounds(true);
          // 起動直後の読み込み中（まだ何も出ていない白い背景）と、canvas が端からずれて置かれたとき（アイギス）は背景を黒にする。
          // canvas がぴったり置かれたら・文字のページだったら元の背景に戻す（透過 canvas や文字ページの見た目を変えない）
          let darkTicks = 0;
          const decideDarkBg = () => {
            const b = document.body;
            if (!b) return true;
            for (const c of document.getElementsByTagName("canvas")) {
              const r = c.getBoundingClientRect();
              if (r.width >= 480 && r.height >= 320) return r.left >= 0.5 || r.top >= 0.5 ? true : false;
            }
            // canvas が出るまで最大 6 秒は待つ（アイギスのように canvas の下に文字があるページもある）
            if (darkTicks < 30) return null;
            const txt = (b.innerText || "").trim();
            return txt.length > 0 ? false : null;
          };
          const darkIv = setInterval(() => {
            if (document.hidden) return;
            darkTicks += 1;
            const want = decideDarkBg();
            const next = want === null ? true : want;
            if (next !== childDarkBg) {
              childDarkBg = next;
              syncChildNoScroll();
            }
            if (darkTicks > 75 || want !== null) clearInterval(darkIv);
          }, 200);
          {
            const first = decideDarkBg();
            childDarkBg = first === null ? true : first;
            syncChildNoScroll();
          }
          window.addEventListener("resize", () => {
            if (childResizeTimer) clearTimeout(childResizeTimer);
            childResizeTimer = setTimeout(() => {
              childResizeTimer = null;
              sendChildCanvasBounds(false);
            }, 250);
          });
          window.addEventListener("scroll", () => {
            if (childLean && ((window.scrollY || 0) !== 0 || (window.scrollX || 0) !== 0)) {
              try { window.scrollTo(0, 0); } catch (e) {}
            }
          }, { passive: true });
          let ticks = 0;
          const iv = setInterval(() => {
            if (!document.hidden) sendChildCanvasBounds(false);
            ticks += 1;
            if (ticks >= 30) {
              clearInterval(iv);
              setInterval(() => {
                if (!document.hidden) sendChildCanvasBounds(false);
              }, 10000);
            }
          }, 1000);
        };
        if (document.readyState === "loading") {
          // 読み込み開始の白い画面を出さない（DOMContentLoaded 後の判定で、文字のページなら元に戻す）
          childDarkBg = true;
          if (document.documentElement) {
            syncChildNoScroll();
          } else {
            const mo = new MutationObserver(() => {
              if (document.documentElement) {
                mo.disconnect();
                syncChildNoScroll();
              }
            });
            mo.observe(document, { childList: true });
          }
          document.addEventListener("DOMContentLoaded", startChildReport);
        } else {
          startChildReport();
        }
      } else if (window.parent) {
        // 3階層目より深いフレーム：ゲームの見た目には一切触らず、大きな canvas の位置だけを親へ伝える。
        // 初めて見るゲームで、ゲーム本体がさらに奥の iframe に入っていても位置を合わせるため
        const deepRelayed = new Map();
        let deepSig = "";
        const deepReport = () => {
          let best = null;
          let bestArea = 0;
          const take = (l, t, w0, h0) => {
            const w = Math.round(w0);
            const h2 = Math.round(h0);
            if (w < 480 || h2 < 320) return;
            const asp = w / h2;
            if (asp < 1.0 || asp > 2.6) return;
            if (w * h2 > bestArea) {
              bestArea = w * h2;
              best = { l, t, w, h: h2 };
            }
          };
          for (const c of document.getElementsByTagName("canvas")) {
            const r = c.getBoundingClientRect();
            take(r.left, r.top, r.width, r.height);
          }
          if (!best) {
            for (const [win, v] of deepRelayed) {
              if (!v.el.isConnected) { deepRelayed.delete(win); continue; }
              const r = v.el.getBoundingClientRect();
              take(r.left + v.b.ox, r.top + v.b.oy, v.b.w, v.b.h);
            }
          }
          if (!best) return;
          const ox = Math.max(0, Math.round(best.l + (window.scrollX || 0)));
          const oy = Math.max(0, Math.round(best.t + (window.scrollY || 0)));
          const sig = `${best.w}x${best.h}+${ox},${oy}`;
          if (sig === deepSig) return;
          deepSig = sig;
          try {
            window.parent.postMessage({ __dfpChildBounds: { w: best.w, h: best.h, ox, oy, cx: 0 } }, "*");
          } catch (e) {}
        };
        window.__dfpMsgHub((ev) => {
          const d = ev && ev.data;
          if (!d || typeof d !== "object" || !d.__dfpChildBounds || typeof d.__dfpChildBounds.w !== "number") return;
          for (const f of document.getElementsByTagName("iframe")) {
            if (f.contentWindow === ev.source) {
              deepRelayed.set(ev.source, { el: f, b: d.__dfpChildBounds });
              deepReport();
              break;
            }
          }
        });
        const startDeep = () => {
          deepReport();
          let resizeTimer = null;
          window.addEventListener("resize", () => {
            if (resizeTimer) clearTimeout(resizeTimer);
            resizeTimer = setTimeout(() => { resizeTimer = null; deepReport(); }, 250);
          });
          let ticks = 0;
          const iv = setInterval(() => {
            if (!document.hidden) deepReport();
            ticks += 1;
            if (ticks >= 30) {
              clearInterval(iv);
              setInterval(() => { if (!document.hidden) deepReport(); }, 10000);
            }
          }, 1000);
        };
        if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", startDeep);
        else startDeep();
      }
      return;
    }

    const AD_HINT_RE = /(^|[-_\s])(ad|ads|adv|advert|banner|bnr|promo|sponsor|footer|header|navi|nav|sns|share|twitter|recommend|campaign|sidebar|copyright|affiliate|floating-ad|overlay-ad|dmm-ntg|dmm_ntg|ntg-recommend|pickup|coupon|pr-banner|game-footer|game_footer|game-header|game_header|fanza-ad|dmm-ad|dmm_ad|dmm-banner|dmm_banner)([-_\s]|$)/i;
    const SAFE_GAME_RE = /(unity|game|stage|canvas|loading|loader|modal|dialog|overlay|popup|audio|sound|login|start|title|play|screen|viewport|app|root)/i;
    const AD_URL_RE = /(ad\.dmm|ads\.dmm|dap\.dmm|\/ads?\/|\/banner\/|\/img\/ad\/|banner|bnr|i-mobile|bance\.jp|ladsp|zucks|doubleclick|googlesyndication|criteo|fluct|microad|fam-8|shinobi|geniee|gssprt|ad-stir|popin|outbrain|taboola|amazon-adsystem|yieldone|nend\.net|kauli|kau\.li|socdm|fout\.jp|logly\.co\.jp|uzou\.jp|speee-ad|gmossp|gmo-ap|adingo|bypass\.jp|admatrix|ad-generation|d2c\.ne\.jp|maist\.jp|mediba\.jp|yads\.|a8\.net|accesstrade|valuecommerce|adcrops|gamefeat|i2i\.jp)/i;
    const PAY_SAFE_RE = /購入しますか|購入確認|DMMポイント|ポイント購入|チャージ|決済|年齢確認|利用規約|同意/;
    const SKIP_SUB = new Set(["SCRIPT", "STYLE", "LINK", "META", "NOSCRIPT", "BR", "HR", "SVG", "PATH"]);
    const STATIC_AD_CSS = [
      '[id*="dmm-ntg"]:not([data-dfp-sub-wrap])',
      '[class*="dmm-ntg"]:not([data-dfp-sub-wrap])',
      '[id*="dmm_ntg"]:not([data-dfp-sub-wrap])',
      '[class*="dmm_ntg"]:not([data-dfp-sub-wrap])',
      '[id*="ntg-recommend"]:not([data-dfp-sub-wrap])',
      '[class*="ntg-recommend"]:not([data-dfp-sub-wrap])',
      '[id*="ad-banner"]:not([data-dfp-sub-wrap])',
      '[class*="ad-banner"]:not([data-dfp-sub-wrap])',
      '[id*="adBanner"]:not([data-dfp-sub-wrap])',
      '[class*="adBanner"]:not([data-dfp-sub-wrap])',
      '[id*="ad_area"]:not([data-dfp-sub-wrap])',
      '[class*="ad_area"]:not([data-dfp-sub-wrap])',
      '[id*="banner_area"]:not([data-dfp-sub-wrap])',
      '[class*="banner_area"]:not([data-dfp-sub-wrap])',
      '[id*="bnr_area"]:not([data-dfp-sub-wrap])',
      '[class*="bnr_area"]:not([data-dfp-sub-wrap])',
      '[id*="dmm-banner"]:not([data-dfp-sub-wrap])',
      '[class*="dmm-banner"]:not([data-dfp-sub-wrap])',
      '[id*="dmm_banner"]:not([data-dfp-sub-wrap])',
      '[class*="dmm_banner"]:not([data-dfp-sub-wrap])',
      '.area-banner:not([data-dfp-sub-wrap])',
      '.foot-banner:not([data-dfp-sub-wrap])',
      '.footer-banner:not([data-dfp-sub-wrap])',
      '.bottom-banner:not([data-dfp-sub-wrap])',
      '.side-banner:not([data-dfp-sub-wrap])',
      '.game_area_frame:not([data-dfp-sub-wrap])',
      'ins.adsbygoogle',
      'iframe[src*="ad.dmm"]',
      'iframe[src*="ads.dmm"]',
      'iframe[src*="dap.dmm"]',
      'iframe[src*="doubleclick"]',
      'iframe[src*="googlesyndication"]',
      'iframe[src*="i-mobile"]',
      'iframe[src*="fluct"]',
      'iframe[src*="microad"]',
      'iframe[src*="zucks"]',
      'iframe[src*="criteo"]',
      'iframe[src*="fam-8"]',
      'iframe[src*="ladsp"]',
      'iframe[src*="geniee"]',
      'iframe[src*="gssprt"]',
      'iframe[src*="ad-stir"]',
      'iframe[src*="shinobi"]',
      'iframe[src*="logly"]',
      'iframe[src*="uzou"]',
      'iframe[src*="gmossp"]',
      'iframe[src*="yads."]',
    ].join(",") + "{display:none!important;visibility:hidden!important;pointer-events:none!important}\n";

    let subLean = true;
    let subStyle = null;
    let lastSentSig = "";
    let childBounds = null;
    let mainElRef = null;
    let pinnedTopReset = false;

    const relayLeanToChildren = (val) => {
      for (const f of document.getElementsByTagName("iframe")) {
        try { f.contentWindow && f.contentWindow.postMessage({ __dfpLean: val }, "*"); } catch (e) {}
      }
    };

    const BELOW_GAME_URL_RE = /[\/_-](bottom|footer)([\/_?.#-]|$)/i;
    const findMainGameEl = () => {
      const cands = [];
      const consider = (el, bonus, minAspect) => {
        const r = el.getBoundingClientRect();
        const w = Math.round(r.width);
        const h2 = Math.round(r.height);
        if (w < 480 || h2 < 320) return;
        const aspect = w / h2;
        if (aspect < minAspect || aspect > 2.6) return;
        // 縦に長い・ほぼ正方形の枠はゲームの下のお知らせ欄であることが多い（例：info_frame 1310x1222）
        const shapeBonus = el.tagName === "IFRAME" && aspect < 1.2 ? 0.5 : 1;
        cands.push({ el, r, score: w * h2 * bonus * shapeBonus });
      };
      for (const c of document.getElementsByTagName("canvas")) consider(c, 1.15, 1.0);
      for (const f of document.getElementsByTagName("iframe")) {
        const src = f.getAttribute("src") || "";
        if (src && AD_URL_RE.test(src)) continue;
        // ゲームの下に置かれた「お知らせ・イベント」欄（例：ティンクルスターナイツの proxy/bottom）は本体より大きいことがある
        consider(f, src && BELOW_GAME_URL_RE.test(src) ? 0.4 : 1.0, 0.2);
      }
      if (cands.length === 0) return null;
      cands.sort((a, b) => b.score - a.score);
      let best = cands[0];
      // 縦に積まれた大きな枠が複数あるときは、上にある方（ゲーム本体）を選ぶ
      for (const c of cands.slice(1)) {
        if (c.r.bottom <= best.r.top + 3 && c.score >= best.score * 0.6) best = c;
      }
      return best.el;
    };

    const isDisjoint = (a, b) =>
      a.bottom <= b.top + 3 || a.top >= b.bottom - 3 || a.right <= b.left + 3 || a.left >= b.right - 3;

    const looksAdOrChrome = (el, sr, mRect) => {
      const tag = el.tagName;
      if (tag === "CANVAS" || tag === "BUTTON" || tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") {
        return false;
      }
      const sig = `${el.id || ""} ${typeof el.className === "string" ? el.className : ""}`;
      if (SAFE_GAME_RE.test(sig) && !AD_HINT_RE.test(sig)) return false;
      if (el.querySelector && el.querySelector("canvas, button, input, textarea, select")) return false;
      // 広告でない iframe を含む部分は、まだ大きさ 0 のゲーム本体かもしれない（例：center_iframe）
      if (tag !== "IFRAME" && el.querySelector) {
        for (const f of el.getElementsByTagName("iframe")) {
          const fs = f.getAttribute("src") || "";
          // src がまだ無い（後で入る）ものも含める
          if (!fs || (!AD_URL_RE.test(fs) && !BELOW_GAME_URL_RE.test(fs))) return false;
        }
      }

      if (tag === "IFRAME") {
        const src = el.getAttribute("src") || "";
        return !!(src && AD_URL_RE.test(src));
      }
      if (tag === "INS" || tag === "ASIDE" || tag === "FOOTER" || tag === "HEADER" || tag === "NAV") return true;
      if (AD_HINT_RE.test(sig)) return true;
      if (sr.bottom <= mRect.top + 3) return true;
      if (tag === "A" && el.getAttribute("href")) return true;
      if (tag === "IMG") {
        const s = el.getAttribute("src") || "";
        if (AD_URL_RE.test(s) || (el.closest && el.closest("a[href]"))) return true;
        if (sr.width >= 80 && sr.height >= 24) return true;
      }
      if (el.querySelector) {
        if (el.querySelector("ins, a[href] img, a[target='_blank']")) return true;
        if (el.querySelector("img, a[href]") && (sr.height >= 28 || sr.width >= 80)) {
          return true;
        }
      }
      try {
        const cs = window.getComputedStyle(el);
        if (cs && cs.backgroundImage && cs.backgroundImage !== "none" && AD_URL_RE.test(cs.backgroundImage)) {
          return true;
        }
      } catch (e) {}
      return false;
    };

    const clearSubCleanup = () => {
      pinnedTopReset = false;
      if (subStyle) subStyle.textContent = "";
      for (const el of document.querySelectorAll("[data-dfp-ad-hide]")) {
        el.removeAttribute("data-dfp-ad-hide");
      }
      for (const el of document.querySelectorAll("[data-dfp-sub-wrap]")) {
        el.removeAttribute("data-dfp-sub-wrap");
      }
    };

    const reportBounds = (mainEl) => {
      if (!mainEl) return;
      const r = mainEl.getBoundingClientRect();
      let w = Math.round(r.width);
      let h2 = Math.round(r.height);
      let ox = Math.max(0, Math.round(r.left + (window.scrollX || 0)));
      let oy = Math.max(0, Math.round(r.top + (window.scrollY || 0)));
      let cx = 0;
      // rox は実際に測った横の位置。cx（真ん中寄せ）のときも捨てずに送る。
      // 枠の幅を DMM が固定しているゲーム（例：オトギフロンティア R）は、枠が縮まず真ん中寄せの位置のままになるため
      let rox = ox;
      if (
        mainEl.tagName === "IFRAME" &&
        childBounds &&
        childBounds.w >= 480 &&
        childBounds.h >= 320 &&
        (childBounds.ox >= 2 || childBounds.oy >= 2 || childBounds.w <= w - 12 || childBounds.w >= w + 12 || childBounds.h <= h2 - 12 || childBounds.h >= h2 + 12)
      ) {
        if (childBounds.w <= 2560 && childBounds.h <= 1440) {
          cx = childBounds.cx ? 1 : 0;
          rox = ox + Math.max(0, childBounds.ox);
          ox += cx ? 0 : childBounds.ox;
          oy += childBounds.oy;
          w = childBounds.w;
          h2 = childBounds.h;
        }
      }
      const sig = `${w}x${h2}+${ox},${oy}:${cx}:${rox}`;
      if (sig === lastSentSig) return;
      lastSentSig = sig;
      const msg =
        window.parent === window.top
          ? { __dfpInnerBounds: { w, h: h2, ox, oy, cx, rox } }
          : { __dfpChildBounds: { w, h: h2, ox, oy, cx } };
      try { window.parent.postMessage(msg, "*"); } catch (e) {}
    };

    const runSubClean = () => {
      if (!document.body) return;
      if (!subLean) {
        clearSubCleanup();
        return;
      }
      // 隠した後でゲーム本体（canvas や広告でない iframe）が中に入ったものは隠すのをやめる
      for (const el of document.querySelectorAll("[data-dfp-ad-hide]")) {
        if (el.tagName === "IFRAME" || !el.querySelector) continue;
        let holdsGame = !!el.querySelector("canvas");
        if (!holdsGame) {
          for (const f of el.getElementsByTagName("iframe")) {
            const fs = f.getAttribute("src") || "";
            if (fs && !AD_URL_RE.test(fs) && !BELOW_GAME_URL_RE.test(fs)) { holdsGame = true; break; }
          }
        }
        if (holdsGame) el.removeAttribute("data-dfp-ad-hide");
      }
      const mainEl = findMainGameEl();
      mainElRef = mainEl;
      if (!mainEl) return;

      const mRect = mainEl.getBoundingClientRect();
      if (mRect.width < 480 || mRect.height < 320) return;

      const keep = new Set();
      let p = mainEl;
      while (p && p !== document.documentElement) {
        keep.add(p);
        if (p !== mainEl && p !== document.body && p.setAttribute && p.getAttribute("data-dfp-sub-wrap") !== "1") {
          p.setAttribute("data-dfp-sub-wrap", "1");
        }
        p = p.parentElement;
      }

      const visited = new Set();
      let cur = mainEl;
      while (cur && cur.parentElement && cur !== document.body) {
        const parent = cur.parentElement;
        for (const sib of parent.children) {
          if (keep.has(sib) || visited.has(sib) || SKIP_SUB.has(sib.tagName)) continue;
          visited.add(sib);
          if (sib.contains && sib.contains(mainEl)) continue;
          const sr = sib.getBoundingClientRect();
          if (sr.width === 0 && sr.height === 0) continue;
          const isTopThinStrip =
            sr.top <= 16 && sr.bottom <= 84 && sr.height <= 80 && sr.width >= mRect.width * 0.5;
          let isBackFrame = false;
          if (!isDisjoint(sr, mRect) && !isTopThinStrip) {
            const hasInteractive =
              sib.tagName === "CANVAS" || sib.tagName === "IFRAME" || sib.tagName === "BUTTON" ||
              sib.tagName === "INPUT" || sib.tagName === "TEXTAREA" || sib.tagName === "SELECT" ||
              (sib.querySelector && sib.querySelector("canvas, iframe, button, input, textarea, select"));
            if (!hasInteractive && !(sib.textContent || "").trim()) {
              try {
                const cs = window.getComputedStyle(sib);
                const zi = parseInt(cs.zIndex, 10);
                if (!Number.isNaN(zi) && zi < 0) isBackFrame = true;
              } catch (e) {}
            }
          }
          if (!isDisjoint(sr, mRect) && !isTopThinStrip && !isBackFrame) continue;
          const txt = (sib.textContent || "").slice(0, 600);
          if (PAY_SAFE_RE.test(txt)) continue;
          if (!isTopThinStrip && !isBackFrame && !looksAdOrChrome(sib, sr, mRect)) continue;
          if (isTopThinStrip) {
            const tag2 = sib.tagName;
            if (tag2 === "CANVAS" || tag2 === "BUTTON" || tag2 === "INPUT" || tag2 === "TEXTAREA" || tag2 === "SELECT") continue;
            if (sib.querySelector && sib.querySelector("canvas, button, input, textarea, select, iframe")) continue;
          }
          const isLeft = !isBackFrame && sr.right <= mRect.left + 3;
          const mode = !isLeft || sib.tagName === "IFRAME" || sib.tagName === "INS" ? "none" : "vis";
          if (sib.getAttribute("data-dfp-ad-hide") !== mode) {
            sib.setAttribute("data-dfp-ad-hide", mode);
          }
        }
        cur = parent;
      }

      for (const f of document.getElementsByTagName("iframe")) {
        if (f === mainEl || keep.has(f) || (f.contains && f.contains(mainEl))) continue;
        const src = f.getAttribute("src") || "";
        if (!src || !AD_URL_RE.test(src)) continue;
        if (/(accounts\.dmm|recaptcha|payment|point|osapi)/i.test(src)) continue;
        const fr = f.getBoundingClientRect();
        if (fr.width === 0 || fr.height === 0 || isDisjoint(fr, mRect)) {
          if (f.getAttribute("data-dfp-ad-hide") !== "none") {
            f.setAttribute("data-dfp-ad-hide", "none");
          }
        }
      }

      if (!subStyle) {
        subStyle = document.createElement("style");
        subStyle.id = "dfp-sub-clean";
        (document.head || document.documentElement).appendChild(subStyle);
      }
      if (mRect.top >= 2) pinnedTopReset = true;
      let childFrameCss = "";
      if (mainEl.tagName === "IFRAME") {
        if (mainEl.getAttribute("data-dfp-main-frame") !== "1") {
          mainEl.setAttribute("data-dfp-main-frame", "1");
        }
        if (childBounds && childBounds.w >= 480 && childBounds.h >= 320) {
          const needW = childBounds.cx ? childBounds.w : (childBounds.w + Math.max(0, childBounds.ox));
          const needH = childBounds.h + Math.max(0, childBounds.oy);
          childFrameCss = `iframe[data-dfp-main-frame]{min-width:${needW}px!important;min-height:${needH}px!important}\n`;
        }
      }
      if ((window.scrollY || 0) !== 0 || (window.scrollX || 0) !== 0) {
        try { window.scrollTo(0, 0); } catch (e) {}
      }
      const bgCss =
        "html,body{background:#000!important;background-image:none!important;margin:0!important;padding:0!important;overflow:hidden!important}\n" +
        "[data-dfp-sub-wrap]{background-color:#000!important;background-image:none!important;border-color:#000!important;box-shadow:none!important;overflow:hidden!important" +
        (pinnedTopReset ? ";top:0!important;margin-top:0!important;padding-top:0!important;border-top:0!important" : "") +
        "}\n" +
        childFrameCss;
      const css = `${bgCss}${STATIC_AD_CSS}[data-dfp-ad-hide="none"]{display:none!important}
[data-dfp-ad-hide="vis"]{visibility:hidden!important;opacity:0!important;pointer-events:none!important}`;
      if (subStyle.textContent !== css) subStyle.textContent = css;

      reportBounds(mainEl);
    };

    window.__dfpMsgHub((ev) => {
      const d = ev && ev.data;
      if (!d || typeof d !== "object") return;
      if (typeof d.__dfpLean === "boolean") {
        if (d.__dfpLean === subLean) return;
        subLean = d.__dfpLean;
        relayLeanToChildren(subLean);
        if (subLean) runSubClean();
        else clearSubCleanup();
      } else if (d.__dfpChildBounds && typeof d.__dfpChildBounds.w === "number") {
        if (mainElRef && mainElRef.tagName === "IFRAME" && ev.source !== mainElRef.contentWindow) return;
        const nb = d.__dfpChildBounds;
        const prev = childBounds;
        if (
          prev &&
          prev.w === nb.w &&
          prev.h === nb.h &&
          prev.ox === nb.ox &&
          prev.oy === nb.oy &&
          (prev.cx ? 1 : 0) === (nb.cx ? 1 : 0)
        ) {
          return;
        }
        childBounds = nb;
        if (mainElRef) {
          lastSentSig = "";
          if (subLean) runSubClean();
          else reportBounds(mainElRef);
        }
      }
    });

    let subTimer = null;
    let heavyObs = null;
    let lightObs = null;
    let stablePasses = 0;
    const schedSub = () => {
      if (subTimer) return;
      subTimer = setTimeout(() => {
        subTimer = null;
        const prevSig = lastSentSig;
        runSubClean();
        if (mainElRef && mainElRef.isConnected && lastSentSig && lastSentSig === prevSig) {
          stablePasses += 1;
          if (stablePasses >= 2 && heavyObs) {
            heavyObs.disconnect();
            heavyObs = null;
            if (!lightObs && document.body) {
              lightObs = new MutationObserver(() => {
                if (!mainElRef || !mainElRef.isConnected) {
                  stablePasses = 0;
                  schedSub();
                }
              });
              lightObs.observe(document.body, { childList: true });
            }
          }
        }
      }, 350);
    };
    const startSub = () => {
      runSubClean();
      if (document.documentElement) {
        heavyObs = new MutationObserver((muts) => {
          for (const m of muts) {
            if (m.type === "attributes" && m.attributeName && m.attributeName.startsWith("data-dfp")) continue;
            if (m.target && (m.target.id === "dfp-sub-clean" || m.target.tagName === "CANVAS")) continue;
            if (m.target && m.target.closest && m.target.closest("[data-dfp-ad-hide]")) continue;
            schedSub();
            return;
          }
        });
        heavyObs.observe(document.documentElement, {
          childList: true,
          subtree: true,
          attributes: true,
          attributeFilter: ["style", "class", "src"],
        });
      }
      window.addEventListener("resize", () => {
        stablePasses = 0;
        schedSub();
      });
      let ticks = 0;
      const iv = setInterval(() => {
        if (!document.hidden && (!mainElRef || !mainElRef.isConnected || ticks < 6)) runSubClean();
        ticks += 1;
        if (ticks >= 16) {
          clearInterval(iv);
          setInterval(() => {
            if (subLean && !document.hidden && (!mainElRef || !mainElRef.isConnected)) runSubClean();
          }, 15000);
        }
      }, 1000);
    };
    if (document.readyState === "loading") {
      document.addEventListener("DOMContentLoaded", startSub);
    } else {
      startSub();
    }
    return;
  }
