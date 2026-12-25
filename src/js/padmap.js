// ---- コントローラー・キー割り当て（メインフレームだけ） ----
// ゲーム画面の表示範囲をアプリへ知らせる（押す場所はこの範囲に対する割合で持つ）。
// 割り当て画面はアプリ（F9）から window.__apPadEditor(...) で開く。
(() => {
  if (!isDmmGamePage) return;
  const maskRect = (id) => {
    const e = document.getElementById(id);
    if (!e) return null;
    const r = e.getBoundingClientRect();
    return r.width > 0 || r.height > 0 ? r : null;
  };
  const gameRect = () => {
    const vw = window.innerWidth || 0;
    const vh = window.innerHeight || 0;
    const l = maskRect("ap-mask-l");
    const r = maskRect("ap-mask-r");
    const t = maskRect("ap-mask-t");
    const b = maskRect("ap-mask-b");
    if (!l && !r && !t && !b) {
      // マスクを使わない置き方（clip-path・GPU 超解像）は core.js の置き方から出す
      const g = gameBox;
      if (!g || !(g.dispW > 0) || !(g.dispH > 0)) return null;
      if (g.gpu) return { x: 0, y: 0, w: g.gw * g.sc, h: g.gh * g.sc };
      const bar = g.mv ? 0 : parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--ap-bar-css")) || 36;
      return { x: (vw - g.dispW) / 2, y: (vh - bar - g.dispH) / 2, w: g.dispW, h: g.dispH };
    }
    const x = l ? l.right : 0;
    const y = t ? t.bottom : 0;
    const x2 = r ? r.left : vw;
    const y2 = b ? b.top : vh;
    if (x2 - x < 64 || y2 - y < 64) return null;
    return { x, y, w: x2 - x, h: y2 - y };
  };
  let lastRectSig = "";
  const reportRect = () => {
    const g = gameRect();
    const sig = g
      ? `${Math.round(g.x)},${Math.round(g.y)},${Math.round(g.w)},${Math.round(g.h)}`
      : "none";
    if (sig === lastRectSig) return;
    lastRectSig = sig;
    send(
      g
        ? { t: "pad_rect", x: g.x, y: g.y, w: g.w, h: g.h }
        : { t: "pad_rect", w: 0, h: 0 },
    );
    // 割り当て画面を開いている間に置き方が変わったら（超解像を止めたときなど）描き直す
    if (st && st.step !== "range") render();
  };
  let rectTicks = 0;
  let rectResizeTimer = null;
  setInterval(() => {
    if (document.hidden) return;
    rectTicks += 1;
    if (st || rectTicks <= 10 || (rectTicks % 4) === 0) reportRect();
  }, 1000);
  window.addEventListener("resize", () => {
    if (rectResizeTimer) clearTimeout(rectResizeTimer);
    rectResizeTimer = setTimeout(() => { rectResizeTimer = null; reportRect(); }, 200);
  });

  // ---- 割り当て画面 ----
  let st = null; // { game, title, binds, cursor, enabled, pad, actions, padNames, step, kind, pending, panelLeft, msg }
  let host = null;
  let root = null;
  const CSS = `
:host{all:initial}
*{box-sizing:border-box;font-family:"Yu Gothic UI","Meiryo",sans-serif}
.panel{position:fixed;top:12px;width:380px;max-height:calc(100vh - 80px);overflow:auto;background:rgba(18,22,32,.96);color:#eef2ff;border:1px solid #4a5a80;border-radius:10px;padding:14px;z-index:2;font-size:14px;line-height:1.5;box-shadow:0 8px 30px rgba(0,0,0,.5)}
.panel.right{right:12px}.panel.left{left:12px}
h2{font-size:17px;margin:0 0 4px}
.sub{color:#b8c3e0;font-size:13px;margin:0 0 10px}
.row{display:flex;align-items:center;gap:8px;padding:7px 0;border-top:1px solid #2c3550}
.row .in{min-width:118px;font-weight:bold;color:#ffd27f}
.row .what{flex:1;color:#dfe6ff}
button{font:inherit;font-size:13px;color:#fff;background:#33415f;border:1px solid #5a6b94;border-radius:6px;padding:5px 10px;cursor:pointer}
button:hover{background:#41527a}
button.on{background:#1f6b45;border-color:#3fbf7f}
button.main{background:#2f5fb3;border-color:#6d9bff}
button.warn{background:#6b2a2a;border-color:#c25b5b}
.btns{display:flex;flex-wrap:wrap;gap:6px;margin:8px 0}
.banner{background:#3a2f10;border:1px solid #c9a24a;color:#ffe2a0;border-radius:8px;padding:10px;margin:8px 0;font-size:15px}
.msg{color:#9df5c5;font-size:13px;margin:6px 0}
.layer{position:fixed;z-index:1;cursor:crosshair;background:rgba(90,150,255,.08);outline:2px dashed #6d9bff}
.mark{position:fixed;z-index:1;pointer-events:none;border:2px solid #ffd27f;background:rgba(255,210,127,.18);color:#111;font-size:12px;font-weight:bold}
.mark span{position:absolute;left:0;top:-20px;background:#ffd27f;padding:1px 5px;border-radius:4px;white-space:nowrap}
.dot{position:fixed;z-index:1;pointer-events:none;width:18px;height:18px;margin:-9px 0 0 -9px;border-radius:50%;border:3px solid #ffd27f;background:rgba(255,210,127,.35)}
.dot span{position:absolute;left:14px;top:-22px;background:#ffd27f;color:#111;font-size:12px;font-weight:bold;padding:1px 5px;border-radius:4px;white-space:nowrap}
.drag{position:fixed;z-index:1;pointer-events:none;border:2px solid #6dff9b;background:rgba(109,255,155,.15)}
.acts{display:grid;grid-template-columns:1fr 1fr;gap:6px}
`;
  const keyName = (vk) => {
    const m = {
      8: "BackSpace",
      9: "Tab",
      13: "Enter",
      32: "スペース",
      33: "PageUp",
      34: "PageDown",
      35: "End",
      36: "Home",
      37: "←",
      38: "↑",
      39: "→",
      40: "↓",
      45: "Insert",
      46: "Delete",
    };
    if (m[vk]) return m[vk];
    if ((vk >= 48 && vk <= 57) || (vk >= 65 && vk <= 90))
      return String.fromCharCode(vk);
    if (vk >= 96 && vk <= 105) return `テンキー${vk - 96}`;
    return `#${vk}`;
  };
  const inputLabel = (inp) => {
    if (inp.startsWith("pad:"))
      return (st && st.padNames && st.padNames[inp.slice(4)]) || inp.slice(4);
    if (inp.startsWith("key:")) return `キー ${keyName(Number(inp.slice(4)))}`;
    return inp;
  };
  const badKey = (vk) =>
    vk === 27 ||
    (vk >= 16 && vk <= 18) ||
    vk === 20 ||
    (vk >= 91 && vk <= 93) ||
    (vk >= 112 && vk <= 135) ||
    vk === 144 ||
    vk === 145 ||
    vk < 8 ||
    vk > 223;
  const actionText = (b) => {
    if (b.do === "app") {
      const a = (st.actions || []).find((x) => x.id === b.id);
      return 'アプリの操作：' + (a ? a.id + ' ' + a.label : b.id);
    }
    const pct = (v) => `${Math.round(v * 100)}%`;
    return b.w > 0 || b.h > 0
      ? `範囲のどこかをランダムに押す（横 ${pct(b.x)}〜${pct(b.x + b.w)}・縦 ${pct(b.y)}〜${pct(b.y + b.h)}）`
      : `決まった場所を押す（横 ${pct(b.x)}・縦 ${pct(b.y)}）`;
  };
  const save = () => {
    send({
      t: "pad_save",
      game: st.game,
      binds: st.binds,
      cursor: st.cursor,
      enabled: st.enabled,
    });
  };
  const close = () => {
    st = null;
    if (host) host.remove();
    host = root = null;
    window.removeEventListener("keydown", onKey, true);
    send({ t: "pad_capture", on: false });
    send({ t: "pad_editor_closed" });
  };
  const finishInput = (inp) => {
    if (!st || st.step !== "input") return;
    st.pending = { in: inp };
    st.msg = "";
    if (st.kind === "app") st.step = "app";
    else st.step = st.kind === "range" ? "range" : "point";
    send({ t: "pad_capture", on: false });
    render();
  };
  const addBind = (b) => {
    st.binds = st.binds.filter((x) => x.in !== b.in);
    st.binds.push(b);
    st.step = "list";
    st.pending = null;
    st.msg = `「${inputLabel(b.in)}」に割り当てました`;
    save();
    render();
  };
  const onKey = (e) => {
    if (!st) return;
    const vk = e.keyCode || 0;
    if (vk === 27) {
      e.preventDefault();
      e.stopPropagation();
      if (st.step === "list") close();
      else {
        st.step = "list";
        st.pending = null;
        st.msg = "やめました";
        send({ t: "pad_capture", on: false });
        render();
      }
      return;
    }
    if (st.step !== "input") return;
    e.preventDefault();
    e.stopPropagation();
    if (badKey(vk)) {
      st.msg =
        "そのキーは使えません（F1〜F12・Esc・Ctrl・Shift・Alt・Windows キーはアプリの操作に使います）";
      render();
      return;
    }
    finishInput(`key:${vk}`);
  };
  const el = (tag, attrs, ...kids) => {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) {
      if (k === "onclick") e.addEventListener("click", v);
      else if (k === "class") e.className = v;
      else e.setAttribute(k, v);
    }
    for (const k of kids) if (k != null) e.append(k);
    return e;
  };
  const render = () => {
    if (!st) return;
    if (!host) {
      host = document.createElement("div");
      host.id = "ap-padmap";
      // ゲーム以外を隠す CSS（body * の visibility / display）に巻き込まれないよう、!important を直接付ける
      host.style.cssText =
        "display:block!important;visibility:visible!important;position:fixed!important;inset:0!important;z-index:2147483646!important;pointer-events:none!important;margin:0!important;padding:0!important;border:0!important;background:none!important";
      root = host.attachShadow({ mode: "open" });
      (document.body || document.documentElement).appendChild(host);
      window.addEventListener("keydown", onKey, true);
    }
    root.innerHTML = "";
    root.append(el("style", {}, CSS));
    const g = gameRect();
    const auto = (e) => {
      e.style.pointerEvents = "auto";
      return e;
    };
    // 割り当て済みの場所を画面に出す
    if (g && st.step !== "point" && st.step !== "range") {
      for (const b of st.binds) {
        if (b.do !== "click") continue;
        if (b.w > 0 || b.h > 0) {
          const m = el(
            "div",
            { class: "mark" },
            el("span", {}, inputLabel(b.in)),
          );
          m.style.cssText = `left:${g.x + b.x * g.w}px;top:${g.y + b.y * g.h}px;width:${b.w * g.w}px;height:${b.h * g.h}px`;
          root.append(m);
        } else {
          const d = el(
            "div",
            { class: "dot" },
            el("span", {}, inputLabel(b.in)),
          );
          d.style.cssText = `left:${g.x + b.x * g.w}px;top:${g.y + b.y * g.h}px`;
          root.append(d);
        }
      }
    }
    // 場所を選ぶ・範囲を選ぶ
    if ((st.step === "point" || st.step === "range") && g) {
      const layer = auto(el("div", { class: "layer" }));
      layer.style.left = `${g.x}px`;
      layer.style.top = `${g.y}px`;
      layer.style.width = `${g.w}px`;
      layer.style.height = `${g.h}px`;
      const frac = (e) => ({
        x: Math.min(1, Math.max(0, (e.clientX - g.x) / g.w)),
        y: Math.min(1, Math.max(0, (e.clientY - g.y) / g.h)),
      });
      if (st.step === "point") {
        layer.addEventListener("click", (e) => {
          const p = frac(e);
          addBind({
            in: st.pending.in,
            do: "click",
            x: p.x,
            y: p.y,
            w: 0,
            h: 0,
          });
        });
      } else {
        let start = null;
        let box = null;
        // 枠の外で離しても受け取れるよう、押した間はポインターをこの層につかまえておく
        layer.addEventListener("pointerdown", (e) => {
          if (e.button !== 0) return;
          start = frac(e);
          if (box) box.remove();
          box = el("div", { class: "drag" });
          root.append(box);
          try {
            layer.setPointerCapture(e.pointerId);
          } catch (err) {}
          e.preventDefault();
        });
        layer.addEventListener("pointermove", (e) => {
          if (!start || !box) return;
          const p = frac(e);
          const x = Math.min(start.x, p.x);
          const y = Math.min(start.y, p.y);
          box.style.cssText = `left:${g.x + x * g.w}px;top:${g.y + y * g.h}px;width:${Math.abs(p.x - start.x) * g.w}px;height:${Math.abs(p.y - start.y) * g.h}px`;
        });
        const finish = (e) => {
          if (!start) return;
          const p = frac(e);
          const x = Math.min(start.x, p.x);
          const y = Math.min(start.y, p.y);
          const w = Math.abs(p.x - start.x);
          const h = Math.abs(p.y - start.y);
          start = null;
          if (w * g.w < 6 || h * g.h < 6) {
            st.msg =
              "範囲が小さすぎます。押したままなぞって四角を作ってください";
            render();
            return;
          }
          addBind({ in: st.pending.in, do: "click", x, y, w, h });
        };
        layer.addEventListener("pointerup", finish);
        layer.addEventListener("pointercancel", () => {
          start = null;
          if (box) box.remove();
          box = null;
        });
      }
      root.append(layer);
    }
    const panel = auto(
      el("div", {
        class: `panel ${st.panelLeft ? "left" : "right"}`,
        tabindex: "-1",
      }),
    );
    panel.append(
      el("h2", {}, "コントローラー・キーの割り当て"),
      el(
        "div",
        { class: "sub" },
        `${st.title || st.game}（このゲームだけに使います）`,
      ),
      el(
        "div",
        { class: "sub" },
        !st.padUse
          ? "コントローラー：OFF（F9 の設定で「コントローラーを使う」を ON にすると使えます）"
          : st.pad
          ? "コントローラー：つながっています"
          : "コントローラー：見つかりません（キーボードの割り当ては使えます）",
      ),
    );
    const tog = el(
      "div",
      { class: "btns" },
      el(
        "button",
        {
          class: st.enabled ? "on" : "",
          onclick: () => {
            st.enabled = !st.enabled;
            save();
            render();
          },
        },
        `割り当てを使う：${st.enabled ? "ON" : "OFF"}`,
      ),
      el(
        "button",
        {
          class: st.cursor ? "on" : "",
          onclick: () => {
            st.cursor = !st.cursor;
            save();
            render();
          },
        },
        `スティックでカーソル操作：${st.cursor ? "ON" : "OFF"}`,
      ),
    );
    panel.append(tog);
    if (st.cursor && st.padUse)
      panel.append(
        el(
          "div",
          { class: "sub" },
          "左スティック＝カーソル移動・A＝左クリック・B＝右クリック・右スティック＝スクロール（A・B に割り当てがあるときは割り当てを優先）",
        ),
      );
    if (st.step === "input") {
      const what =
        st.kind === "app"
          ? "アプリの操作"
          : st.kind === "range"
            ? "範囲のどこかを押す動き"
            : "決まった場所を押す動き";
      panel.append(
        el(
          "div",
          { class: "banner" },
          `${what}を割り当てます。使いたいキーか、コントローラーのボタンを押してください（やめるときは Esc）`,
        ),
      );
      panel.append(
        el(
          "div",
          { class: "btns" },
          el(
            "button",
            {
              onclick: () => {
                st.step = "list";
                send({ t: "pad_capture", on: false });
                render();
              },
            },
            "やめる",
          ),
        ),
      );
    } else if (st.step === "point") {
      panel.append(
        el(
          "div",
          { class: "banner" },
          g
            ? `「${inputLabel(st.pending.in)}」で押す場所を、ゲーム画面でクリックしてください（やめるときは Esc）`
            : "ゲーム画面の位置が分かりません。ゲームだけを表示（F2）にしてからやり直してください",
        ),
      );
      panel.append(
        el(
          "div",
          { class: "btns" },
          el(
            "button",
            {
              onclick: () => {
                st.step = "list";
                render();
              },
            },
            "やめる",
          ),
        ),
      );
    } else if (st.step === "range") {
      panel.append(
        el(
          "div",
          { class: "banner" },
          g
            ? `「${inputLabel(st.pending.in)}」で押す範囲を、ゲーム画面で押したままなぞって四角で囲んでください。押すたびにこの中のどこかをランダムに押します（やめるときは Esc）`
            : "ゲーム画面の位置が分かりません。ゲームだけを表示（F2）にしてからやり直してください",
        ),
      );
      panel.append(
        el(
          "div",
          { class: "btns" },
          el(
            "button",
            {
              onclick: () => {
                st.step = "list";
                render();
              },
            },
            "やめる",
          ),
        ),
      );
    } else if (st.step === "app") {
      panel.append(
        el(
          "div",
          { class: "banner" },
          `「${inputLabel(st.pending.in)}」で行うアプリの操作を選んでください`,
        ),
      );
      const grid = el("div", { class: "acts" });
      for (const a of st.actions || []) {
        grid.append(
          el(
            "button",
            {
              onclick: () =>
                addBind({ in: st.pending.in, do: "app", id: a.id }),
            },
            `${a.id} ${a.label}`,
          ),
        );
      }
      panel.append(
        grid,
        el(
          "div",
          { class: "btns" },
          el(
            "button",
            {
              onclick: () => {
                st.step = "list";
                render();
              },
            },
            "やめる",
          ),
        ),
      );
    } else {
      const start = (kind) => {
        st.kind = kind;
        st.step = "input";
        st.msg = "";
        send({ t: "pad_capture", on: true });
        render();
        setTimeout(() => {
          try {
            panel.focus();
          } catch (e) {}
        }, 0);
      };
      panel.append(
        el(
          "div",
          { class: "btns" },
          el(
            "button",
            { class: "main", onclick: () => start("point") },
            "＋ 決まった場所を押す",
          ),
          el(
            "button",
            { class: "main", onclick: () => start("range") },
            "＋ 範囲のどこかをランダムに押す",
          ),
          el(
            "button",
            { class: "main", onclick: () => start("app") },
            "＋ アプリの操作（F1〜F11）",
          ),
        ),
      );
      if (st.binds.length === 0)
        panel.append(
          el(
            "div",
            { class: "sub" },
            "まだ割り当てはありません。上のボタンから追加してください。",
          ),
        );
      for (const b of st.binds) {
        panel.append(
          el(
            "div",
            { class: "row" },
            el("span", { class: "in" }, inputLabel(b.in)),
            el("span", { class: "what" }, actionText(b)),
            el(
              "button",
              {
                class: "warn",
                onclick: () => {
                  st.binds = st.binds.filter((x) => x !== b);
                  st.msg = `「${inputLabel(b.in)}」の割り当てを消しました`;
                  save();
                  render();
                },
              },
              "削除",
            ),
          ),
        );
      }
    }
    if (st.msg) panel.append(el("div", { class: "msg" }, st.msg));
    panel.append(
      el(
        "div",
        { class: "btns" },
        el(
          "button",
          {
            onclick: () => {
              st.panelLeft = !st.panelLeft;
              render();
            },
          },
          st.panelLeft ? "この欄を右へ移す" : "この欄を左へ移す",
        ),
        el("button", { onclick: close }, "閉じる（Esc）"),
      ),
    );
    root.append(panel);
    if (st.step === "input")
      setTimeout(() => {
        try {
          panel.focus();
        } catch (e) {}
      }, 0);
  };
  window.__apPadEditor = (d) => {
    if (!d) return;
    if (d.open === false) {
      close();
      return;
    }
    if (typeof d.captured === "string") {
      if (st && st.step === "input") finishInput(d.captured);
      return;
    }
    if (typeof d.pad === "boolean" && st && d.open !== true) {
      st.pad = d.pad;
      render();
      return;
    }
    if (d.open === true) {
      reportRect();
      st = {
        game: d.game,
        title: d.title,
        binds: Array.isArray(d.binds) ? d.binds : [],
        cursor: !!d.cursor,
        enabled: d.enabled !== false,
        pad: !!d.pad,
        padUse: d.padUse !== false,
        actions: d.actions || [],
        padNames: d.padNames || {},
        step: "list",
        kind: "",
        pending: null,
        panelLeft: false,
        msg: "",
      };
      render();
    }
  };
})();
