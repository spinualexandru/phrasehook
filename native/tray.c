// Linux StatusNotifierItem and its flat com.canonical.dbusmenu. All I/O is
// dispatched by the daemon's poll loop, including registration with a new panel.
#include <errno.h>
#include <png.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <systemd/sd-bus.h>

#define WATCHER "org.kde.StatusNotifierWatcher"
#define ITEM "/StatusNotifierItem"
#define MENU "/Menu"
#define DBUSMENU "com.canonical.dbusmenu"

// These IDs are also the events consumed by Tray.poll in Blood. Distinct
// actions keep a click on an old menu harmless after an external pause/resume.
enum { DISABLE = 1, ENABLE, SETTINGS, QUIT };

struct tray {
    sd_bus *bus;
    int event;
    int paused;
    uint32_t revision;
    unsigned char pixels[32 * 32 * 4];
};

static const unsigned char icon[] = {
#embed "../assets/brand/icons/dark/phrasehook-32.png"
};

static int property(sd_bus *bus, const char *path, const char *interface,
                    const char *name, sd_bus_message *reply, void *data, sd_bus_error *error) {
    struct tray *tray = data;
    if (!strcmp(name, "Category")) return sd_bus_message_append(reply, "s", "ApplicationStatus");
    if (!strcmp(name, "Id")) return sd_bus_message_append(reply, "s", "phrasehook");
    if (!strcmp(name, "Title")) return sd_bus_message_append(reply, "s", "Phrasehook");
    if (!strcmp(name, "Status")) return sd_bus_message_append(reply, "s", "Active");
    if (!strcmp(name, "Menu")) return sd_bus_message_append(reply, "o", MENU);
    if (!strcmp(name, "ItemIsMenu")) return sd_bus_message_append(reply, "b", 1);
    if (!strcmp(name, "Version")) return sd_bus_message_append(reply, "u", 3u);
    if (!strcmp(name, "IconPixmap")) {
        int r = sd_bus_message_open_container(reply, 'a', "(iiay)");
        if (r >= 0) r = sd_bus_message_open_container(reply, 'r', "iiay");
        if (r >= 0) r = sd_bus_message_append(reply, "ii", 32, 32);
        if (r >= 0) r = sd_bus_message_append_array(reply, 'y', tray->pixels, sizeof tray->pixels);
        if (r >= 0) r = sd_bus_message_close_container(reply);
        if (r >= 0) r = sd_bus_message_close_container(reply);
        return r;
    }
    return sd_bus_message_append(reply, "s", "");
}

static const char *labels[] = { NULL, "Disable", "Enable", "Settings", "Quit" };

static int layout(sd_bus_message *msg, void *data, sd_bus_error *error) {
    struct tray *tray = data;
    int action = tray->paused ? ENABLE : DISABLE;
    // Each child is a variant containing (id, properties, children).
    return sd_bus_reply_method_return(msg, "u(ia{sv}av)", tray->revision, 0,
        1, "children-display", "s", "submenu", 3,
        "(ia{sv}av)", action, 1, "label", "s", labels[action], 0,
        "(ia{sv}av)", SETTINGS, 1, "label", "s", labels[SETTINGS], 0,
        "(ia{sv}av)", QUIT, 1, "label", "s", labels[QUIT], 0);
}

// Some panels fetch the tree first and request its labels separately.
static int group_properties(sd_bus_message *msg, void *data, sd_bus_error *error) {
    struct tray *tray = data;
    const void *ids;
    size_t size;
    int r = sd_bus_message_read_array(msg, 'i', &ids, &size);
    if (r <= 0) return -EINVAL;
    int all[] = { 0, tray->paused ? ENABLE : DISABLE, SETTINGS, QUIT };
    const int *requested = size ? ids : all;
    sd_bus_message *reply = NULL;
    r = sd_bus_message_new_method_return(msg, &reply);
    if (r >= 0) r = sd_bus_message_open_container(reply, 'a', "(ia{sv})");
    for (size_t i = 0; r >= 0 && i < (size ? size : sizeof all) / sizeof(int); ++i) {
        int id = requested[i];
        if (id == 0) r = sd_bus_message_append(reply, "(ia{sv})", 0, 1, "children-display", "s", "submenu");
        else if (id == all[1] || id == SETTINGS || id == QUIT)
            r = sd_bus_message_append(reply, "(ia{sv})", id, 1, "label", "s", labels[id]);
    }
    if (r >= 0) r = sd_bus_message_close_container(reply);
    if (r >= 0) r = sd_bus_send(tray->bus, reply, NULL);
    sd_bus_message_unref(reply);
    return r;
}

static int about_to_show(sd_bus_message *msg, void *data, sd_bus_error *error) {
    if (sd_bus_message_is_method_call(msg, DBUSMENU, "AboutToShowGroup"))
        return sd_bus_reply_method_return(msg, "aiai", 0, 0);
    return sd_bus_reply_method_return(msg, "b", 0);
}

static int event(sd_bus_message *msg, void *data, sd_bus_error *error) {
    struct tray *tray = data;
    int grouped = sd_bus_message_is_method_call(msg, DBUSMENU, "EventGroup");
    if (grouped && sd_bus_message_enter_container(msg, 'a', "(isvu)") < 0) return -EINVAL;
    do {
        int id;
        const char *type;
        if (grouped && sd_bus_message_enter_container(msg, 'r', "isvu") <= 0) break;
        int r = sd_bus_message_read(msg, "is", &id, &type);
        if (r <= 0) return -EINVAL;
        if (!strcmp(type, "clicked") && id >= DISABLE && id <= QUIT) tray->event = id;
        if (!grouped) return sd_bus_reply_method_return(msg, "");
        if (sd_bus_message_skip(msg, "vu") < 0 || sd_bus_message_exit_container(msg) < 0) return -EINVAL;
    } while (!tray->event);
    return sd_bus_reply_method_return(msg, "ai", 0);
}

static int activate(sd_bus_message *msg, void *data, sd_bus_error *error) {
    struct tray *tray = data;
    tray->event = SETTINGS;
    return sd_bus_reply_method_return(msg, "");
}

static const sd_bus_vtable item[] = {
    SD_BUS_VTABLE_START(0),
    SD_BUS_PROPERTY("Category", "s", property, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("Id", "s", property, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("Title", "s", property, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("Status", "s", property, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("IconName", "s", property, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("IconPixmap", "a(iiay)", property, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("Menu", "o", property, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("ItemIsMenu", "b", property, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_METHOD("Activate", "ii", "", activate, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_VTABLE_END
};

static const sd_bus_vtable menu[] = {
    SD_BUS_VTABLE_START(0),
    SD_BUS_PROPERTY("Version", "u", property, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_METHOD("GetLayout", "iias", "u(ia{sv}av)", layout, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("GetGroupProperties", "aias", "a(ia{sv})", group_properties, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("AboutToShow", "i", "b", about_to_show, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("AboutToShowGroup", "ai", "aiai", about_to_show, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("Event", "isvu", "", event, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("EventGroup", "a(isvu)", "ai", event, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_SIGNAL("LayoutUpdated", "ui", 0),
    SD_BUS_VTABLE_END
};

static int register_item(sd_bus_message *msg, void *data, sd_bus_error *error) {
    struct tray *tray = data;
    if (msg) {
        const char *name, *old_owner, *new_owner;
        if (sd_bus_message_read(msg, "sss", &name, &old_owner, &new_owner) <= 0 || !*new_owner)
            return 0;
    }
    // No reply needed: if the panel is absent we'll try again on NameOwnerChanged.
    sd_bus_message *call = NULL;
    int r = sd_bus_message_new_method_call(tray->bus, &call, WATCHER,
        "/StatusNotifierWatcher", WATCHER, "RegisterStatusNotifierItem");
    if (r >= 0) r = sd_bus_message_set_auto_start(call, 0);
    if (r >= 0) r = sd_bus_message_set_expect_reply(call, 0);
    if (r >= 0) r = sd_bus_message_append(call, "s", ITEM);
    if (r >= 0) r = sd_bus_send(tray->bus, call, NULL);
    sd_bus_message_unref(call);
    return r;
}

void phrasehook_tray_close(struct tray *tray) {
    if (!tray) return;
    sd_bus_close_unref(tray->bus);
    free(tray);
}

struct tray *phrasehook_tray_open(void) {
    struct tray *tray = calloc(1, sizeof *tray);
    if (!tray) return NULL;
    png_image image = { .version = PNG_IMAGE_VERSION };
    if (!png_image_begin_read_from_memory(&image, icon, sizeof icon)) goto fail;
    image.format = PNG_FORMAT_ARGB;
    if (image.width != 32 || image.height != 32 ||
        !png_image_finish_read(&image, NULL, tray->pixels, 0, NULL)) goto fail;
    tray->revision = 1;
    if (sd_bus_open_user(&tray->bus) < 0 ||
        sd_bus_add_object_vtable(tray->bus, NULL, ITEM, "org.kde.StatusNotifierItem", item, tray) < 0 ||
        sd_bus_add_object_vtable(tray->bus, NULL, MENU, DBUSMENU, menu, tray) < 0 ||
        sd_bus_add_match_async(tray->bus, NULL, "type='signal',sender='org.freedesktop.DBus',"
            "interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='" WATCHER "'",
            register_item, NULL, tray) < 0 ||
        register_item(NULL, tray, NULL) < 0) goto fail;
    return tray;
fail:
    png_image_free(&image);
    phrasehook_tray_close(tray);
    return NULL;
}

int phrasehook_tray_poll(struct tray *tray, int paused) {
    if (tray->paused != paused) {
        tray->paused = paused;
        sd_bus_emit_signal(tray->bus, MENU, DBUSMENU, "LayoutUpdated", "ui", ++tray->revision, 0);
    }
    // Bound the work on the audio thread even if a client floods the bus.
    tray->event = 0;
    for (int i = 0; i < 32 && !tray->event; ++i) {
        int r = sd_bus_process(tray->bus, NULL);
        if (r < 0) return -1;
        if (!r) break;
    }
    return tray->event;
}
