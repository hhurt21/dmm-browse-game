# ソースの日本語の文字列を抜き出して src/i18n_en.txt の「日本語\t英語」の表を最新にする。
# 使い方: python tools/i18n_extract.py          （表に無い文字列を英語欄が空のまま足す）
#         python tools/i18n_extract.py --check  （英語欄が空の行の数だけ出す）
# format! の {} {:.1} {name} などは全部 {} にそろえる（実行時は型で照合する）。
import os, re, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SRC = os.path.join(ROOT, "src")
TABLE = os.path.join(SRC, "i18n_en.txt")
CHAR = re.compile(r"'(\\.|\\u\{[0-9a-fA-F]+\}|[^\\'])'")
RAW = re.compile(r'b?r(#*)"')
JP = re.compile(r"[\u3040-\u30ff\u4e00-\u9fff\uff01-\uff5e]")
SKIP_FILES = {"i18n.rs"}


def rust_strings(t):
    i, n = 0, len(t)
    while i < n:
        c = t[i]
        if t.startswith("//", i):
            j = t.find("\n", i)
            i = n if j < 0 else j
            continue
        if t.startswith("/*", i):
            j = t.find("*/", i + 2)
            i = n if j < 0 else j + 2
            continue
        if c == "'":
            # char literal or lifetime
            m = CHAR.match(t, i)
            i += len(m.group(0)) if m else 1
            continue
        m = RAW.match(t, i) if c in "br" else None
        if m and (i == 0 or not (t[i - 1].isalnum() or t[i - 1] == "_")):
            hashes = m.group(1)
            end = '"' + hashes
            j = t.find(end, i + len(m.group(0)))
            if j < 0:
                return
            yield t[i + len(m.group(0)):j]
            i = j + len(end)
            continue
        if c == '"':
            j = i + 1
            out = []
            while j < n and t[j] != '"':
                if t[j] == "\\":
                    e = t[j + 1]
                    if e == "n": out.append("\n")
                    elif e == "t": out.append("\t")
                    elif e == "r": out.append("\r")
                    elif e == "0": out.append("\0")
                    elif e == "\n":
                        j += 2
                        while j < n and t[j] in " \t\r\n": j += 1
                        continue
                    elif e == "\r":
                        j += 3
                        while j < n and t[j] in " \t\r\n": j += 1
                        continue
                    elif e == "u":
                        k = t.find("}", j)
                        out.append(chr(int(t[j + 3:k], 16)))
                        j = k + 1
                        continue
                    elif e == "x":
                        out.append(chr(int(t[j + 2:j + 4], 16)))
                        j += 4
                        continue
                    else: out.append(e)
                    j += 2
                    continue
                out.append(t[j])
                j += 1
            yield "".join(out)
            i = j + 1
            continue
        i += 1


def js_strings(t):
    for m in re.finditer(r"'((?:[^'\\\n]|\\.)*)'|\"((?:[^\"\\\n]|\\.)*)\"|`((?:[^`\\]|\\.)*)`", t):
        s = m.group(1) or m.group(2) or m.group(3) or ""
        s = re.sub(r"\$\{[^}]*\}", "{}", s)
        yield s.replace("\\n", "\n").replace("\\'", "'").replace('\\"', '"')


def to_template(s):
    # {{ }} はそのまま文字、{...} は差し込み口
    s = s.replace("{{", "\x01").replace("}}", "\x02")
    s = re.sub(r"\{[^{}]*\}", "{}", s)
    return s.replace("\x01", "{").replace("\x02", "}")


def esc(s):
    return s.replace("\\", "\\\\").replace("\t", "\\t").replace("\n", "\\n").replace("\r", "")


def unesc(s):
    return re.sub(r"\\(.)", lambda m: {"n": "\n", "t": "\t", "\\": "\\"}.get(m.group(1), m.group(1)), s)


def collect():
    found = {}
    for dp, _, fs in os.walk(SRC):
        for f in sorted(fs):
            if f in SKIP_FILES: continue
            p = os.path.join(dp, f)
            rel = os.path.relpath(p, SRC).replace("\\", "/")
            if f.endswith(".rs"):
                t = open(p, encoding="utf-8").read()
                it = (to_template(s) for s in rust_strings(t))
            elif f.endswith(".js"):
                it = js_strings(open(p, encoding="utf-8").read())
            else:
                continue
            for s in it:
                if JP.search(s) and s.strip():
                    found.setdefault(s, rel)
    # 更新したあとに出す変更点（版\t内容）
    wn = os.path.join(SRC, "whats_new.txt")
    if os.path.exists(wn):
        for line in open(wn, encoding="utf-8"):
            ver, _, body = line.rstrip("\r\n").partition("\t")
            if body and not ver.startswith("#") and JP.search(body):
                found.setdefault(body, "whats_new.txt")
    return found


def load():
    rows = {}
    if os.path.exists(TABLE):
        for line in open(TABLE, encoding="utf-8"):
            line = line.rstrip("\r\n")
            if not line or line.startswith("#"): continue
            ja, _, en = line.partition("\t")
            rows[unesc(ja)] = unesc(en)
    return rows


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    found = collect()
    rows = load()
    if "--check" in sys.argv:
        empty = [k for k in found if not rows.get(k)]
        print("strings", len(found), "untranslated", len(empty))
        for k in empty[:20]: print("  ", found[k], repr(k)[:80])
        return
    for k, f in found.items():
        rows.setdefault(k, "")
    by_file = {}
    for k in rows:
        by_file.setdefault(found.get(k, "~unused"), []).append(k)
    with open(TABLE, "w", encoding="utf-8", newline="\n") as w:
        w.write("# 日本語\t英語（英語が空の行は日本語のまま出る）。tools/i18n_extract.py で足す。{} は数字などの差し込み口\n")
        for f in sorted(by_file):
            w.write("#@ " + f + "\n")
            for k in by_file[f]:
                w.write(esc(k) + "\t" + esc(rows[k]) + "\n")
    print("rows", len(rows), "new", sum(1 for k in rows if not rows[k]))


if __name__ == "__main__":
    main()
