"""PROTOTYPE: add the feedr blocks to the two cloned layouts and two keys to keys.json."""
import json, sys
home = sys.argv[1]
def has(n, mod): return (n.get("content") or {}).get("mod") == mod or any(has(c, mod) for c in n.get("children", []))
p = f"{home}/layouts/feedr-a.json"; a = json.load(open(p))
if not has(a, "feedr-proto"):
    a["children"].append({"id": "feedr", "type": "block", "size": {"px": 300}, "min": 44, "max": 520,
                          "content": {"mod": "feedr-proto", "props": {"variant": "A"}}})
    json.dump(a, open(p, "w"), indent=2)
p = f"{home}/layouts/feedr-b.json"; b = json.load(open(p))
if not has(b, "feedr-proto"):
    side = next(c for c in b["children"] if c["id"] == "sidebar")
    lists = next(c for c in side["children"] if c["id"] == "sidebar-lists")
    for part in ("feed", "threads"):
        lists["children"].append({"id": f"feedr-{part}", "type": "block", "size": {"weight": 1}, "min": 90,
                                  "content": {"mod": "feedr-proto", "props": {"variant": "B", "part": part}}})
    json.dump(b, open(p, "w"), indent=2)
k = f"{home}/keys.json"; s = open(k).read()
if "feedr-proto" not in s:
    s = s.replace('"cmd-b": "layout.toggle:sidebar",', '"cmd-b": "layout.toggle:sidebar",\n    "cmd-shift-j": "mod.open:feedr-proto",\n    "cmd-j": "layout.toggle:feedr",', 1)
    open(k, "w").write(s)
