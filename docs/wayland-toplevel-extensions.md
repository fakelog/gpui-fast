# Candidate: lifetime-bound Wayland extensions

This proposal is for native Linux clients that need to use a compositor's
additional protocol on an actual GPUI xdg_toplevel. The concrete consumer is
a global menu, but the backend is protocol agnostic. It does not draw a menu,
open another display connection, create a second role or change GPUI's
rendering, shell or keyboard handling.

`attach_wayland_toplevel_extension` resolves only a registered live native
toplevel and passes its owned typed connection and surface/toplevel proxies.
Resources are owned by the native window and released before role destruction.
The main WaylandSource pumps guest queues after reading, including guest-only
wire events. No idle timer. The weak returned handle stops resolving after
teardown or a guest error. A factory returning None (missing compositor global)
does not create a binding.

The optional activation helper records only a compositor-issued nonzero serial
for the matching keyboard-focused surface. It updates the existing
activation/selection context, not the key or pointer press trackers. The
compositor still validates the input serial; no synthetic input or new
permission is issued. Dispatch callbacks must enqueue UI actions instead of
reentering native teardown.

The test uses a real isolated socket and the existing Wayland source; it
covers guest-only events, window identity, unsupported surface, live handle,
cleanup, and activation rejection after close. Real compositor testing is
separate. This is a proposed new Linux API, not a promise of upstream acceptance.
