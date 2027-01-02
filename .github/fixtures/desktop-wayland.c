/* Minimal test server, not a compositor or screen capture tool. */
#include <assert.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#include <wayland-server.h>
#include "layer-shell-server.h"

static struct wl_display *display;
static struct wl_resource *role, *surface, *buffer, *first_buffer;
static uint32_t serial, width, height, anchor;
static int32_t scale = 1, zone = -1;
static bool non_focus, empty_input, acked, destroyed, disconnected;
static unsigned frames;

static void destroy(struct wl_client *client, struct wl_resource *resource) {
    (void)client;
    wl_resource_destroy(resource);
}
static void release_surface(struct wl_resource *resource) {
    (void)resource;
    destroyed = true;
}
static void rect(struct wl_client *c, struct wl_resource *r, int32_t x, int32_t y, int32_t w, int32_t h) {
    (void)c; (void)x; (void)y; (void)w; (void)h;
    wl_resource_set_user_data(r, r);
}
static const struct wl_region_interface region_api = {destroy, rect, rect};
static void attach(struct wl_client *c, struct wl_resource *r, struct wl_resource *b, int32_t x, int32_t y) {
    (void)c; (void)r; (void)x; (void)y;
    buffer = b;
}
static void damage(struct wl_client *c, struct wl_resource *r, int32_t x, int32_t y, int32_t w, int32_t h) {
    (void)c; (void)r; (void)x; (void)y; (void)w; (void)h;
}
static void input(struct wl_client *c, struct wl_resource *r, struct wl_resource *region) {
    (void)c; (void)r;
    empty_input = region && !wl_resource_get_user_data(region);
}
static void buffer_scale(struct wl_client *c, struct wl_resource *r, int32_t factor) {
    (void)c; (void)r;
    scale = factor;
}
static void configure(uint32_t w, uint32_t h) {
    serial = wl_display_next_serial(display);
    acked = false;
    zwlr_layer_surface_v1_send_configure(role, serial, w, h);
}
static void commit(struct wl_client *c, struct wl_resource *r) {
    (void)c; (void)r;
    if (!serial) {
        assert(!buffer && empty_input && non_focus && zone == 0);
        assert(anchor == (ZWLR_LAYER_SURFACE_V1_ANCHOR_TOP | ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT));
        assert(width == 328 && height == 720);
        configure(width, height);
        return;
    }
    assert(acked && buffer && frames < 2);
    struct wl_shm_buffer *shm = wl_shm_buffer_get(buffer);
    assert(shm && wl_shm_buffer_get_format(shm) == WL_SHM_FORMAT_ARGB8888);
    assert(scale == (frames ? 2 : 1));
    assert(wl_shm_buffer_get_width(shm) == (frames ? 480 : 328));
    assert(wl_shm_buffer_get_height(shm) == (frames ? 1200 : 720));
    wl_shm_buffer_begin_access(shm);
    const uint32_t *pixels = wl_shm_buffer_get_data(shm);
    size_t mid = wl_shm_buffer_get_height(shm) * wl_shm_buffer_get_stride(shm) / 8;
    assert((pixels[0] >> 24) == 0 && (pixels[mid + 25] >> 24) > 150);
    wl_shm_buffer_end_access(shm);
    if (frames++ == 0) {
        first_buffer = buffer; /* Keep it busy until the second commit. */
        wl_surface_send_preferred_buffer_scale(surface, 2);
        configure(240, 600);
    } else {
        assert(buffer != first_buffer);
        wl_buffer_send_release(first_buffer);
        wl_buffer_send_release(buffer);
        zwlr_layer_surface_v1_send_closed(role);
    }
    buffer = NULL;
}
static const struct wl_surface_interface surface_api = {
    .destroy = destroy, .attach = attach, .damage = damage, .set_input_region = input,
    .commit = commit, .set_buffer_scale = buffer_scale, .damage_buffer = damage,
};
static void create_surface(struct wl_client *c, struct wl_resource *r, uint32_t id) {
    surface = wl_resource_create(c, &wl_surface_interface, wl_resource_get_version(r), id);
    wl_resource_set_implementation(surface, &surface_api, NULL, release_surface);
}
static void create_region(struct wl_client *c, struct wl_resource *r, uint32_t id) {
    (void)r;
    struct wl_resource *region = wl_resource_create(c, &wl_region_interface, 1, id);
    wl_resource_set_implementation(region, &region_api, NULL, NULL);
}
static const struct wl_compositor_interface compositor_api = {
    .create_surface = create_surface, .create_region = create_region,
};
static void compositor_bind(struct wl_client *c, void *data, uint32_t v, uint32_t id) {
    (void)data;
    wl_resource_set_implementation(wl_resource_create(c, &wl_compositor_interface, v, id),
                                   &compositor_api, NULL, NULL);
}
static void set_size(struct wl_client *c, struct wl_resource *r, uint32_t w, uint32_t h) {
    (void)c; (void)r;
    width = w;
    height = h;
}
static void set_anchor(struct wl_client *c, struct wl_resource *r, uint32_t value) {
    (void)c; (void)r;
    anchor = value;
}
static void set_zone(struct wl_client *c, struct wl_resource *r, int32_t value) {
    (void)c; (void)r;
    zone = value;
}
static void set_margin(struct wl_client *c, struct wl_resource *r, int32_t t, int32_t right,
                       int32_t b, int32_t l) {
    (void)c; (void)r;
    assert(t == 14 && right == 14 && b == 0 && l == 0);
}
static void set_keyboard(struct wl_client *c, struct wl_resource *r, uint32_t mode) {
    (void)c; (void)r;
    non_focus = mode == ZWLR_LAYER_SURFACE_V1_KEYBOARD_INTERACTIVITY_NONE;
}
static void ack(struct wl_client *c, struct wl_resource *r, uint32_t configured) {
    (void)c; (void)r;
    assert(configured == serial);
    acked = true;
}
static const struct zwlr_layer_surface_v1_interface role_api = {
    .set_size = set_size, .set_anchor = set_anchor, .set_exclusive_zone = set_zone,
    .set_margin = set_margin, .set_keyboard_interactivity = set_keyboard,
    .ack_configure = ack, .destroy = destroy,
};
static void get_role(struct wl_client *c, struct wl_resource *r, uint32_t id,
                     struct wl_resource *s, struct wl_resource *output,
                     uint32_t layer, const char *name) {
    assert(s == surface && !output && layer == ZWLR_LAYER_SHELL_V1_LAYER_BOTTOM);
    assert(strcmp(name, "aye") == 0);
    role = wl_resource_create(c, &zwlr_layer_surface_v1_interface, wl_resource_get_version(r), id);
    wl_resource_set_implementation(role, &role_api, NULL, NULL);
}
static const struct zwlr_layer_shell_v1_interface shell_api = {.get_layer_surface = get_role};
static void shell_bind(struct wl_client *c, void *data, uint32_t v, uint32_t id) {
    (void)data;
    wl_resource_set_implementation(wl_resource_create(c, &zwlr_layer_shell_v1_interface, v, id),
                                   &shell_api, NULL, NULL);
}
static void client_gone(struct wl_listener *listener, void *data) {
    (void)listener; (void)data;
    disconnected = true;
}
static struct wl_listener gone_listener = {.notify = client_gone};
static void client_created(struct wl_listener *listener, void *data) {
    (void)listener;
    wl_client_add_destroy_listener(data, &gone_listener);
}
static struct wl_listener create_listener = {.notify = client_created};

int main(void) {
    display = wl_display_create();
    assert(display);
    assert(wl_global_create(display, &wl_compositor_interface, 6, NULL, compositor_bind));
    assert(wl_display_init_shm(display) == 0);
    assert(wl_global_create(display, &zwlr_layer_shell_v1_interface, 1, NULL, shell_bind));
    assert(wl_display_add_socket(display, "aye-test") == 0);
    wl_display_add_client_created_listener(display, &create_listener);
    puts("ready");
    fflush(stdout);
    for (int i = 0; i < 100 && !disconnected; i++) {
        assert(wl_event_loop_dispatch(wl_display_get_event_loop(display), 100) >= 0);
        wl_display_flush_clients(display);
    }
    bool passed = disconnected && destroyed && frames == 2;
    wl_display_destroy(display);
    return passed ? 0 : 1;
}
