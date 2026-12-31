/* Wire-level control (not a GPUI client). Send two separately identified buffer
 * commits in the same flush so Sway supersedes the first before repainting. */
#define _GNU_SOURCE
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "presentation-time.h"
#include "xdg-shell.h"

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wp_presentation *presentation;
static struct xdg_wm_base *shell;
static struct wl_output *outputs[2];

static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version) {
#define BIND(type, target) if (!strcmp(interface, #type)) \
    target = wl_registry_bind(registry, name, &type##_interface, 1)
    BIND(wl_compositor, compositor);
    BIND(wl_shm, shm);
    BIND(wp_presentation, presentation);
    BIND(xdg_wm_base, shell);
#undef BIND
    if (!strcmp(interface, "wl_output") && !outputs[0]) {
        outputs[0] = wl_registry_bind(registry, name, &wl_output_interface, 1);
        outputs[1] = wl_registry_bind(registry, name, &wl_output_interface, 1);
    }
}

static void removed(void *data, struct wl_registry *registry, uint32_t name) {}
static void ping(void *data, struct xdg_wm_base *base, uint32_t serial) {
    xdg_wm_base_pong(base, serial);
}
static void configure(void *ready, struct xdg_surface *surface, uint32_t serial) {
    xdg_surface_ack_configure(surface, serial);
    *(bool *)ready = true;
}

static const struct wl_registry_listener registry_listener = { global, removed };
static const struct xdg_wm_base_listener shell_listener = { .ping = ping };
static const struct xdg_surface_listener surface_listener = { .configure = configure };

struct frame { enum { PENDING, PRESENTED, DISCARDED } result; unsigned int output_mask; };
static void presented(void *state, struct wp_presentation_feedback *feedback,
                      uint32_t hi, uint32_t lo, uint32_t ns, uint32_t refresh,
                      uint32_t seq_hi, uint32_t seq_lo, uint32_t flags) {
    struct frame *frame = state;
    assert(frame->result == PENDING);
    frame->result = PRESENTED;
    wp_presentation_feedback_destroy(feedback);
}
static void discarded(void *state, struct wp_presentation_feedback *feedback) {
    struct frame *frame = state;
    assert(frame->result == PENDING);
    frame->result = DISCARDED;
    wp_presentation_feedback_destroy(feedback);
}
static void sync_output(void *state, struct wp_presentation_feedback *feedback, struct wl_output *output) {
    struct frame *frame = state;
    if (output == outputs[0]) frame->output_mask |= 1;
    if (output == outputs[1]) frame->output_mask |= 2;
}
static const struct wp_presentation_feedback_listener results = {
    .sync_output = sync_output,
    .presented = presented, .discarded = discarded,
};

static void commit(struct wl_surface *surface, struct wl_buffer *buffer, struct frame *state) {
    struct wp_presentation_feedback *feedback = wp_presentation_feedback(presentation, surface);
    wp_presentation_feedback_add_listener(feedback, &results, state);
    wl_surface_attach(surface, buffer, 0, 0);
    wl_surface_damage(surface, 0, 0, 32, 32);
    wl_surface_commit(surface);
}

int main(void) {
    struct wl_display *display = wl_display_connect(NULL);
    assert(display);
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &registry_listener, NULL);
    assert(wl_display_roundtrip(display) >= 0 && compositor && shm && presentation && shell);
    xdg_wm_base_add_listener(shell, &shell_listener, NULL);
    struct wl_surface *surface = wl_compositor_create_surface(compositor);
    struct xdg_surface *xdg = xdg_wm_base_get_xdg_surface(shell, surface);
    bool ready = false;
    xdg_surface_add_listener(xdg, &surface_listener, &ready);
    struct xdg_toplevel *toplevel = xdg_surface_get_toplevel(xdg);
    xdg_toplevel_set_app_id(toplevel, "gpui-discard-control");
    wl_surface_commit(surface);
    while (!ready) assert(wl_display_dispatch(display) >= 0);

    const int stride = 32 * 4, bytes = 32 * stride;
    int fd = memfd_create("discard-control", MFD_CLOEXEC);
    assert(fd >= 0 && ftruncate(fd, 2 * bytes) == 0);
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, 2 * bytes);
    struct wl_buffer *a = wl_shm_pool_create_buffer(pool, 0, 32, 32, stride, WL_SHM_FORMAT_XRGB8888);
    struct wl_buffer *b = wl_shm_pool_create_buffer(pool, bytes, 32, 32, stride, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);

    // Empty the client send buffer: both observed commits fit a single flush.
    assert(wl_display_roundtrip(display) >= 0);
    struct frame older = {0}, newer = {0};
    commit(surface, a, &older);
    commit(surface, b, &newer);
    while (older.result == PENDING || newer.result == PENDING) assert(wl_display_dispatch(display) >= 0);
    assert(older.result == DISCARDED && newer.result == PRESENTED);
    // This fixture uses one Sway output, explicitly bound twice. wlroots
    // reports both aliases, rather than two presentations or two monitors.
    assert(newer.output_mask == 3);
    puts("PASS wire control: superseded buffer discarded, replacement presented, both output aliases observed");
    wl_display_disconnect(display);
}
