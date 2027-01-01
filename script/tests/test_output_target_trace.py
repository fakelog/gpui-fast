"""Negative controls for the wire validator, not observations of a compositor."""
from pathlib import Path
import unittest

from output_target_trace import check


def output(global_id, obj, name):
    return f'''wl_registry#2.global({global_id}, "wl_output", 4)
wl_registry#2.bind({global_id}, "wl_output", 4, new id wl_output#{obj})
wl_output#{obj}.name("{name}")
wl_output#{obj}.done()'''


def role(label, output):
    return f'zwlr_layer_shell_v1#15.get_layer_surface(new id zwlr_layer_surface_v1#8, wl_surface#7, {output}, 3, "gpui-output-{label}")'


def reject(label):
    return f'GPUI-OUTPUT reject-begin {label}\nGPUI-OUTPUT reject-end {label}'


LATE_BIND = output(29, 21, "HEADLESS-2")
SYNC = 'wl_display#1.sync(new id wl_callback#24)'
TRACE = '\n'.join([
    'wl_registry#2.bind(9, "zwlr_layer_shell_v1", 4, new id zwlr_layer_shell_v1#15)',
    output(28, 20, "HEADLESS-1"),
    'GPUI-OUTPUT late-begin',
    'wl_display#1.sync(new id wl_callback#23)', LATE_BIND, 'wl_callback#23.done(7)',
    SYNC, 'wl_callback#24.done(9)', 'GPUI-OUTPUT late-end',
    reject("old-revision"),
    'GPUI-OUTPUT target first HEADLESS-1 20', role("first", "wl_output#20"),
    "GPUI-PRESENTED (output=Some(DisplayId(20)))",
    'GPUI-OUTPUT target second HEADLESS-2 21', role("second", "wl_output#21"),
    "GPUI-PRESENTED (output=Some(DisplayId(21)))",
    'wl_registry#2.global_remove(29)', reject("removed"),
    output(30, 21, "HEADLESS-2"), reject("reused"),
    'GPUI-OUTPUT target replacement HEADLESS-2 21', role("replacement", "wl_output#21"),
    "GPUI-PRESENTED (output=Some(DisplayId(21)))",
    role("auto", "null"), 'GPUI-OUTPUT finished',
])


class ValidatorControls(unittest.TestCase):
    def test_repeated_live_announcements_on_hosted_sway(self):
        # Trimmed output-target.trace from run 53132187248. WSI registry
        # snapshots repeat global 45; only global_remove retires its binding.
        fixture = Path(__file__).parent / 'fixtures' / 'output-target-reannounce.log'
        trace = fixture.read_text(encoding="utf-8").splitlines()
        check(trace)
        for event in [
            'wl_registry@2.global_remove(45)',
            'wl_registry@2.bind(46, "wl_output", 4, new id [unknown]@25)',
        ]:
            with self.subTest(event=event), self.assertRaises(ValueError):
                check([line for line in trace if line != event])

    def test_protocol_object_number_can_be_reused(self):
        check(TRACE.replace("#", "@").splitlines())

    def test_raw_ack_may_precede_rust_dispatch_of_the_earlier_announcement(self):
        announcement, rest = LATE_BIND.split("\n", 1)
        reordered = (announcement + "\nwl_callback#23.done(7)\n" + rest)
        check(TRACE.replace(LATE_BIND + "\nwl_callback#23.done(7)", reordered).splitlines())

    def test_auto_role_requires_compositor_selected_output(self):
        check(TRACE.replace(role("auto", "null"), role("auto", "nil")).splitlines())
        for explicit in ("wl_output#20", "wl_output#21"):
            with self.subTest(output=explicit), self.assertRaises(ValueError):
                check(TRACE.replace(role("auto", "null"), role("auto", explicit)).splitlines())

    def test_rejects_false_witnesses(self):
        for old, new in [
            (role("second", "wl_output#21"), role("second", "null")),
            (role("second", "wl_output#21"), role("second", "wl_output#20")),
            ("GPUI-PRESENTED (output=Some(DisplayId(21)))", "GPUI-PRESENTED (output=None)"),
            ("GPUI-PRESENTED (output=Some(DisplayId(21)))", "GPUI-PRESENTED (output=Some(DisplayId(20)))"),
            (LATE_BIND + "\nwl_callback#23.done(7)", "wl_callback#23.done(7)\n" + LATE_BIND),
            (SYNC, ''),
            ('wl_callback#24.done(9)', ''),
            (LATE_BIND, LATE_BIND.replace('wl_output#21.done()', '')),
            ('wl_registry#2.global_remove(29)', 'wl_registry#3.global_remove(29)'),
            ('GPUI-OUTPUT reject-end reused', role("reused", "null") + '\nGPUI-OUTPUT reject-end reused'),
            (output(30, 21, "HEADLESS-2"), output(30, 21, "HEADLESS-2").replace('wl_registry#2', 'wl_registry#3')),
        ]:
            with self.subTest(old=old, new=new), self.assertRaises(ValueError):
                check(TRACE.replace(old, new).splitlines())

    def test_done_after_barrier_is_not_evidence(self):
        trace = TRACE.replace(LATE_BIND, LATE_BIND.removesuffix("\nwl_output#21.done()"))
        with self.assertRaises(ValueError):
            check(trace.replace("GPUI-OUTPUT late-end", "GPUI-OUTPUT late-end\nwl_output#21.done()").splitlines())


if __name__ == "__main__":
    unittest.main()
