"""Author-supplied choice information for the oq publisher."""
import json
import re


def entries(args, flag, count):
    while flag in args:
        start = args.index(flag)
        values = args[start + 1:start + count + 1]
        if len(values) != count or any(v.startswith("--") or not v.strip() for v in values):
            raise SystemExit(f"{flag} requires {count} non-empty arguments")
        del args[start:start + count + 1]
        yield [v.strip() for v in values]


def comparison(choices, tradeoffs, rec, why):
    keys = [k for k, _ in choices]
    if len(keys) != len(set(keys)) or len(keys) > 10 or any(
            not re.fullmatch(r"[\w.-]{1,80}", k) or not label.strip() for k, label in choices):
        raise SystemExit("Use up to 10 distinct choice keys with a description of each outcome")
    if rec and (rec not in keys or not why.strip()):
        raise SystemExit("Recommend one existing key and explain it with --why")
    if why and not rec:
        raise SystemExit("--why requires --rec KEY")
    if not keys and not tradeoffs:
        return None
    cards = {}
    for key, pro, con in tradeoffs:
        values = [pro.strip(), con.strip()]
        if key in cards or key not in keys:
            raise SystemExit("Each --tradeoff key must match exactly one choice")
        if (values[0].casefold() == values[1].casefold() or any(
                len(v) > 195 or not any(c.isalnum() for c in v)
                or v.casefold() in {"n/a", "none", "tbd", "todo", "unknown", "pro", "con"}
                for v in values)):
            raise SystemExit(f"Give {key} a real benefit and drawback, each under 196 characters")
        cards[key] = dict(key=key, benefit=values[0], cost=values[1])
    missing = [k for k in keys if k not in cards]
    if missing:
        raise SystemExit('Add --tradeoff KEY "benefit" "drawback" for ' + ", ".join(missing))
    return json.dumps(dict(cards=[cards[k] for k in keys]))


def store_fields(con, data):
    if data is None:
        return {}
    if not con.in_transaction:
        con.execute("begin immediate")
    if "tradeoffs" not in [col[1] for col in con.execute("pragma table_info(items)")]:
        con.execute("alter table items add column tradeoffs text")
    return {"tradeoffs": data}


def edit(con, args, now):
    ref, field, *rest = args
    if field not in ("prs", "title", "body", "rec", "lane", "why", "tradeoffs"):
        raise SystemExit("Unknown question field")
    con.execute("begin immediate")
    result = con.execute("select * from items where ref=?", (ref,))
    row = result.fetchone()
    if not row:
        raise SystemExit("Question not found")
    item = dict(zip([d[0] for d in result.description], row))
    changes = {}
    if field == "tradeoffs":
        if item["kind"] != "q" or item["status"] != "open":
            raise SystemExit("Only open questions accept trade-offs")
        details = list(entries(rest, "--tradeoff", 3))
        if rest or not details:
            raise SystemExit('Use oq edit REF tradeoffs --tradeoff KEY "benefit" "drawback" ...')
    else:
        if field == "rec":
            reasons = list(entries(rest, "--why", 1))
            if len(reasons) != 1:
                raise SystemExit('Use oq edit REF rec KEY --why "reason"')
            changes["why"] = reasons[0][0]
        changes[field] = " ".join(rest)
        cards = json.loads(item.get("tradeoffs") or "{}").get("cards", [])
        details = [(c["key"], c["benefit"], c["cost"]) for c in cards]
    if item["kind"] == "q" and item["status"] == "open" and field != "lane":
        updated = {**item, **changes}
        data = comparison(json.loads(item["choices"] or "[]"), details, updated["rec"], updated["why"] or "")
        changes.update(store_fields(con, data))
    columns = ", ".join(f"{key}=?" for key in changes)
    con.execute(f"update items set {columns}, updated=? where ref=?", [*changes.values(), now(), ref])
