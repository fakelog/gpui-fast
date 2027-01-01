"""Check real libwayland-client logs; wl_surface.frame is deliberately not evidence."""

import re
import sys


def check(role, lines, count=2):
    roots, shells, attached, pending = {}, {}, {}, {}
    registry_for = {}
    wire_presented = {}
    gpui = generations = 0
    for line in lines:
        # Wayland debug output used @ in older versions and # in newer releases.
        line = line.replace("@", "#")
        if m := re.search(r"GPUI-PRESENTED \(output=(None|Some\(DisplayId\(\d+\)\))\)", line):
            gpui += 1
            if m[1] not in wire_presented.get(gpui, set()):
                raise ValueError(f"GPUI credited surface {gpui} / {m[1]} without matching prior native evidence")
        if m := re.search(r'wl_registry#(\d+)\.bind\(\d+, "(wp_presentation|xdg_wm_base|zwlr_layer_shell_v1|wl_output)", \d+, new id [^#]+#(\d+)\)', line):
            registry_for[m[3]] = m[1]
        if m := re.search(r"xdg_wm_base#(\d+)\.get_xdg_surface\(new id xdg_surface#(\d+), wl_surface#(\d+)", line):
            shells[m[2]] = m[3], registry_for[m[1]]
        role_surface = None
        if role in {"xdg", "both"} and (m := re.search(r"xdg_surface#(\d+)\.get_toplevel\(", line)):
            role_surface = shells[m[1]]
        if role in {"layer", "both"} and (m := re.search(r"zwlr_layer_shell_v1#(\d+)\.get_layer_surface\(new id [^,]+, wl_surface#(\d+)", line)):
            role_surface = m[2], registry_for[m[1]]
        if role_surface is not None:
            generations += 1
            surface, registry = role_surface
            roots[surface] = generations, registry
        if m := re.search(r"wp_presentation#(\d+)\.feedback\(wl_surface#(\d+), new id wp_presentation_feedback#(\d+)\)", line):
            # Mesa can request its own feedback on the same window. Only
            # the manager from the registry that created the role is GPUI's.
            surface = roots.get(m[2])
            if surface and registry_for.get(m[1]) == surface[1]:
                pending[m[3]] = [surface, None, set()]
        if m := re.search(r"wl_surface#(\d+)\.attach\(([^,]+),", line):
            attached[m[1]] = bool(re.search(r"wl_buffer#\d+", m[2]))
        if m := re.search(r"wl_surface#(\d+)\.commit\(", line):
            for state in pending.values():
                if state[0] == roots.get(m[1]) and state[1] is None:
                    state[1] = attached.get(m[1], False)
            attached.pop(m[1], None)
        if m := re.search(r"wp_presentation_feedback#(\d+)\.sync_output\(([^)]+)\)", line):
            state = pending.get(m[1])
            if state:
                output = re.fullmatch(r"wl_output#(\d+)", m[2])
                known = output and registry_for.get(output[1]) == state[0][1]
                state[2].add(output[1] if known else None)
        if m := re.search(r"wp_presentation_feedback#(\d+)\.(presented|discarded)\(", line):
            state = pending.pop(m[1], None)
            if state is not None and m[2] == "presented":
                if state[1] is not True:
                    raise ValueError("presented feedback was not latched with a new buffer")
                scopes = state[2] - {None}
                single = next(iter(scopes)) if len(scopes) == 1 else None
                scope = f"Some(DisplayId({single}))" if single is not None else "None"
                wire_presented.setdefault(state[0][0], set()).add(scope)
        if m := re.search(r"wl_surface#(\d+)\.destroy\(", line):
            roots.pop(m[1], None)
            attached.pop(m[1], None)
    if gpui != count or len(wire_presented) != count:
        raise ValueError(f"expected {count} {role} surfaces presented, got GPUI={gpui}, wire={wire_presented}")
    print(f"PASS {role}: {count} GPUI receipts match terminal wire feedback on submitted buffers")


if __name__ == "__main__":
    with open(sys.argv[2], encoding="utf-8", errors="replace") as trace:
        check(sys.argv[1], trace)
