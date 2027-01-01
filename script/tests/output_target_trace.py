"""Qualify exact LayerShell targets by registry binding lifetime, not just wl_output number."""
from dataclasses import dataclass
import re
import sys

from presentation_trace import check as check_presentation

BIND = re.compile(r'wl_registry#(\d+)\.bind\((\d+), "(wl_output|zwlr_layer_shell_v1)", (\d+), new id [^#]+#(\d+)\)')
LAYER = re.compile(r'zwlr_layer_shell_v1#(\d+)\.get_layer_surface\(new id [^,]+, wl_surface#\d+, ([^,]+), \d+, "([^"]+)"\)')


def need(condition, message):
    if not condition:
        raise ValueError(message)


@dataclass(eq=False)
class Binding:
    announced: int
    # Object numbers may be recycled. A new Bind creates a distinct record.
    obj: str
    bound: int
    name: str = ""
    named: int = -1
    done: int = -1
    first_named_done: int = -1
    removed: int = -1


def check(raw):
    lines = [line.replace("@", "#").strip() for line in raw]
    # Ignore outputs bound by WSI through its own registry. Select the GPUI
    # registry from the manager that actually assigned the fixture roles.
    role_lines = [line for line in lines if ".get_layer_surface(" in line]
    roles = [m for line in role_lines if (m := LAYER.search(line))]
    need(len(roles) == len(role_lines), "unrecognized native layer request")
    need([m[3] for m in roles] == [f"gpui-output-{label}" for label in
         ("first", "second", "replacement", "auto")], "unexpected/missing native layer role")
    managers = {m[1] for m in roles}
    registries = {m[1] for line in lines if (m := BIND.search(line))
                  and m[3] == "zwlr_layer_shell_v1" and m[5] in managers}
    need(len(managers) == 1 and len(registries) == 1, "ambiguous GPUI registry")
    registry, = registries

    announced, bound, observed, markers, requested = {}, {}, {}, {}, {}
    syncs, done = [], {}
    inflight_reject = None
    pending_receipt = None
    receipts = []
    rejects = []
    for n, line in enumerate(lines):
        if m := re.search(r'wl_registry#(\d+)\.global\((\d+), "wl_output", \d+\)', line):
            if m[1] == registry:
                # WAYLAND_DEBUG may include another connection's registry
                # snapshot with the same numeric registry ID. An advertisement
                # cannot start a new lifetime while the global is still live.
                announced.setdefault(m[2], n)
        if m := BIND.search(line):
            if m[1] == registry and m[3] == "wl_output":
                need(int(m[4]) >= 4 and m[2] in announced, "missing v4 output announcement")
                bound[m[5]] = Binding(announced[m[2]], m[5], n)
        if m := re.search(r'wl_output#(\d+)\.name\("([^"]+)"\)', line):
            if b := bound.get(m[1]):
                need(not b.name or b.name == m[2], "literal name changed on a live binding")
                if b.named < 0:
                    b.name, b.named = m[2], n
        if m := re.search(r"wl_output#(\d+)\.done\(\)", line):
            if b := bound.get(m[1]):
                b.done = n
                if b.named >= 0 and b.first_named_done < 0:
                    b.first_named_done = n
        if m := re.search(r"wl_registry#(\d+)\.global_remove\((\d+)\)", line):
            if m[1] == registry and (global_event := announced.pop(m[2], None)) is not None:
                for b in list(bound.values()):
                    if b.announced == global_event:
                        b.removed = n
                        del bound[b.obj]
        if m := re.search(r"wl_display#1\.sync\(new id wl_callback#(\d+)\)", line):
            record = [n, None]
            syncs.append(record)
            done[m[1]] = record
        if m := re.search(r"wl_callback#(\d+)\.done\(", line):
            if (record := done.pop(m[1], None)) is not None:
                record[1] = n
        if m := re.search(r"GPUI-OUTPUT (late-begin|late-end|finished)$", line):
            need(m[1] not in markers, "duplicate stage")
            markers[m[1]] = n
        if m := re.search(r"GPUI-OUTPUT reject-(begin|end) ([\w-]+)$", line):
            if m[1] == "begin":
                need(inflight_reject is None, "nested stale probe")
                inflight_reject = m[2]
            else:
                need(inflight_reject == m[2], "stale probe did not finish")
                rejects.append(m[2])
                inflight_reject = None
        if m := re.search(r"GPUI-OUTPUT target (\w+) ([\w-]+) (\d+)$", line):
            b = bound.get(m[3])
            need(b and b.name == m[2] and b.named < b.done < n, "target not a completed live binding")
            observed[m[1]] = b
        if m := LAYER.search(line):
            need(inflight_reject is None, "rejected request created a native role")
            label = m[3].removeprefix("gpui-output-")
            if label == "auto":
                need(m[2] in {"nil", "null"}, "auto: expected compositor-selected output")
            else:
                output = re.fullmatch(r"wl_output#(\d+)", m[2])
                need(output and bound.get(output[1]) is observed.get(label)
                     and label in observed, f"{label}: wrong wl_output or null fallback")
                need(pending_receipt is None, "previous target had no confirmed receipt")
                pending_receipt = label
                requested[label] = n
        if pending_receipt and "GPUI-PRESENTED" in line:
            feedback = re.search(r"GPUI-PRESENTED \(output=Some\(DisplayId\((\d+)\)\)\)", line)
            need(feedback and bound.get(feedback[1]) is observed[pending_receipt],
                 f"{pending_receipt}: no terminal receipt for the same live binding")
            receipts.append(pending_receipt)
            pending_receipt = None
    need(receipts == ["first", "second", "replacement"], "missing exact output receipts")
    need(markers.keys() == {"late-begin", "late-end", "finished"}, "missing probe stage")
    need(rejects == ["old-revision", "removed", "reused"] and not inflight_reject, "missing stale checks")
    a, b, c = (observed[k] for k in ("first", "second", "replacement"))
    need(a.name != b.name and c.name == b.name, "expected two literal names and same-name replacement")
    need(b is not c and requested["second"] < b.removed < c.announced <= c.bound
         and a.removed < 0, "no genuine remove / same-name re-add")
    begin, end = markers["late-begin"], markers["late-end"]
    need(begin < b.bound < b.named < end, "not a late-bound output")
    late = [(sent, ack) for sent, ack in syncs if begin < sent < end and ack and ack < end]
    # libwayland can log ack1 while filling the Rust event queue, before Rust
    # dispatches the earlier registry.global and emits bind. Both must precede
    # sync2; ordering bind vs the C-level ack1 print is not guaranteed.
    need(any(s1 < b.announced < ack1 < s2 < ack2 and b.announced <= b.bound < s2
             and b.named < b.first_named_done < ack2
             for s1, ack1 in late for s2, ack2 in late),
         "late global was not bound and completed across two acknowledged syncs")
    print(f"PASS exact native targets {a.name}, {b.name}: late bind/name/done, stale revision, remove/re-add")


if __name__ == "__main__":
    with open(sys.argv[1], encoding="utf-8", errors="replace") as trace:
        lines = trace.readlines()
    check(lines)
    check_presentation("both", lines, count=5)
