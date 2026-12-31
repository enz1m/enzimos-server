// SPDX-License-Identifier: MIT
//
// enzimos-server-kiosk: the server's own dashboard, full screen on the local
// console. It shows exactly one origin (the API on this machine) and trusts
// only certificates issued by the server's own CA, which the API shares in
// /run/enzimos-server-console. Navigation elsewhere is refused.
//
// The setup code, readable only by the console account, is passed to the page
// in the URL fragment, which browsers never send over the network. A pairing
// code, which the API writes to a file only the console can read, is handed
// to the page directly, so it shows on this screen even when nobody is
// signed in. The server's network addresses reach the page the same way, for
// the setup screen to show where other devices can open the dashboard.

#include <arpa/inet.h>
#include <ifaddrs.h>
#include <net/if.h>

#include <wpe/webkit.h>
#include <wpe/wpe-platform.h>

#define DEFAULT_ORIGIN "https://localhost"
#define CONSOLE_DIR "/run/enzimos-server-console"
#define RETRY_SECONDS 2

typedef struct {
    WebKitWebView *view;
    GTlsCertificate *ca;
    char *origin;
    char *ca_path;
    char *token_path;
    char *pairing_path;
    char *pairing_shown;
    char *addresses_shown;
    gboolean setup_shown;
    guint retry;
} Kiosk;

static char *read_token(const char *path) {
    char *contents = NULL;
    if (!g_file_get_contents(path, &contents, NULL, NULL))
        return NULL;
    g_strstrip(contents);
    // The code is digits and dashes; anything else is ignored.
    for (const char *c = contents; *c; c++) {
        if (!g_ascii_isdigit(*c) && *c != '-') {
            g_free(contents);
            return NULL;
        }
    }
    return contents;
}

// The API writes the pending pairing as one JSON object; anything else
// counts as none.
static char *read_pairing(const char *path) {
    char *contents = NULL;
    if (!g_file_get_contents(path, &contents, NULL, NULL))
        return g_strdup("null");
    g_strstrip(contents);
    gboolean plain = contents[0] == '{' && g_str_has_suffix(contents, "}") && strlen(contents) < 2048;
    for (const char *c = contents; plain && *c; c++)
        plain = (unsigned char) *c >= 0x20;
    if (!plain) {
        g_free(contents);
        return g_strdup("null");
    }
    return contents;
}

// The page takes these calls only once its texts are loaded, which can be after
// the load has finished. Until then the value counts as not shown.
static void on_shown(GObject *view, GAsyncResult *result, gpointer data) {
    char **shown = data;
    g_autoptr(JSCValue) taken = webkit_web_view_evaluate_javascript_finish(WEBKIT_WEB_VIEW(view), result, NULL);
    if (!taken || !jsc_value_to_boolean(taken))
        g_clear_pointer(shown, g_free);
}

static void show(Kiosk *kiosk, const char *function, const char *json, char **shown) {
    if (g_strcmp0(json, *shown) == 0)
        return;
    g_autofree char *script = g_strdup_printf("!!window.%s && (window.%s(%s), true)", function, function, json);
    g_free(*shown);
    *shown = g_strdup(json);
    webkit_web_view_evaluate_javascript(kiosk->view, script, -1, NULL, NULL, NULL, on_shown, shown);
}

static gboolean show_pairing(gpointer data) {
    Kiosk *kiosk = data;
    g_autofree char *pairing = read_pairing(kiosk->pairing_path);
    show(kiosk, "enzimosConsolePairing", pairing, &kiosk->pairing_shown);
    return G_SOURCE_CONTINUE;
}

// Container and VM bridges are not ways to reach the server.
static gboolean is_virtual_bridge(const char *name) {
    static const char *const prefixes[] = {"docker", "br-", "veth", "virbr", "vnet", "podman", "cni", "flannel", "tap"};
    for (gsize i = 0; i < G_N_ELEMENTS(prefixes); i++) {
        if (g_str_has_prefix(name, prefixes[i]))
            return TRUE;
    }
    return FALSE;
}

// The addresses other devices can reach, as a JSON array of strings.
static char *read_addresses(void) {
    GString *json = g_string_new("[");
    struct ifaddrs *all = NULL;
    if (getifaddrs(&all) == 0) {
        for (struct ifaddrs *i = all; i; i = i->ifa_next) {
            char text[INET6_ADDRSTRLEN];
            const void *address = NULL;
            if (!i->ifa_addr || !(i->ifa_flags & IFF_UP) || (i->ifa_flags & IFF_LOOPBACK) || is_virtual_bridge(i->ifa_name))
                continue;
            if (i->ifa_addr->sa_family == AF_INET) {
                const struct in_addr *v4 = &((const struct sockaddr_in *) i->ifa_addr)->sin_addr;
                if ((ntohl(v4->s_addr) & 0xffff0000) != 0xa9fe0000)
                    address = v4;
            } else if (i->ifa_addr->sa_family == AF_INET6) {
                const struct in6_addr *v6 = &((const struct sockaddr_in6 *) i->ifa_addr)->sin6_addr;
                if (!IN6_IS_ADDR_LINKLOCAL(v6))
                    address = v6;
            }
            if (address && inet_ntop(i->ifa_addr->sa_family, address, text, sizeof text))
                g_string_append_printf(json, "%s\"%s\"", json->len > 1 ? "," : "", text);
        }
        freeifaddrs(all);
    }
    return g_string_free(g_string_append_c(json, ']'), FALSE);
}

static gboolean show_addresses(gpointer data) {
    Kiosk *kiosk = data;
    g_autofree char *addresses = read_addresses();
    show(kiosk, "enzimosConsoleAddresses", addresses, &kiosk->addresses_shown);
    return G_SOURCE_CONTINUE;
}

static void on_load_changed(WebKitWebView *view, WebKitLoadEvent event, gpointer data) {
    Kiosk *kiosk = data;
    (void) view;
    // A new page has not seen the current pairing or addresses yet.
    if (event == WEBKIT_LOAD_FINISHED) {
        g_clear_pointer(&kiosk->pairing_shown, g_free);
        show_pairing(kiosk);
        g_clear_pointer(&kiosk->addresses_shown, g_free);
        show_addresses(kiosk);
    }
}

static char *start_uri(Kiosk *kiosk) {
    g_autofree char *token = read_token(kiosk->token_path);
    kiosk->setup_shown = token && *token;
    if (kiosk->setup_shown)
        return g_strdup_printf("%s/#setup=%s", kiosk->origin, token);
    return g_strdup_printf("%s/", kiosk->origin);
}

// The code can come after the page has loaded, when the disks take a while.
// The query makes it a new page: a changed fragment alone would not load it.
static gboolean show_setup(gpointer data) {
    Kiosk *kiosk = data;
    g_autofree char *token = kiosk->setup_shown || kiosk->retry ? NULL : read_token(kiosk->token_path);
    if (token && *token) {
        g_autofree char *uri = g_strdup_printf("%s/?setup#setup=%s", kiosk->origin, token);
        kiosk->setup_shown = TRUE;
        webkit_web_view_load_uri(kiosk->view, uri);
    }
    return G_SOURCE_CONTINUE;
}

static gboolean load_ca(Kiosk *kiosk) {
    if (kiosk->ca)
        return TRUE;
    g_autoptr(GError) error = NULL;
    kiosk->ca = g_tls_certificate_new_from_file(kiosk->ca_path, &error);
    if (!kiosk->ca)
        g_message("waiting for the server's certificate: %s", error->message);
    return kiosk->ca != NULL;
}

static gboolean retry_load(gpointer data) {
    Kiosk *kiosk = data;
    kiosk->retry = 0;
    if (!load_ca(kiosk)) {
        kiosk->retry = g_timeout_add_seconds(RETRY_SECONDS, retry_load, kiosk);
        return G_SOURCE_REMOVE;
    }
    g_autofree char *uri = start_uri(kiosk);
    webkit_web_view_load_uri(kiosk->view, uri);
    return G_SOURCE_REMOVE;
}

static void schedule_retry(Kiosk *kiosk) {
    if (!kiosk->retry)
        kiosk->retry = g_timeout_add_seconds(RETRY_SECONDS, retry_load, kiosk);
}

static gboolean same_origin(Kiosk *kiosk, const char *uri) {
    return g_str_has_prefix(uri, kiosk->origin)
        && (uri[strlen(kiosk->origin)] == '/' || uri[strlen(kiosk->origin)] == '\0');
}

// Accepts a certificate only if the server's CA issued it, it is valid now and
// it names the host, then pins it for that host and loads again.
static gboolean on_tls_error(WebKitWebView *view, const char *uri, GTlsCertificate *certificate,
                             GTlsCertificateFlags errors, gpointer data) {
    Kiosk *kiosk = data;
    (void) errors;
    g_autoptr(GUri) parsed = g_uri_parse(uri, G_URI_FLAGS_NONE, NULL);
    const char *host = parsed ? g_uri_get_host(parsed) : NULL;
    if (!host || !same_origin(kiosk, uri) || !load_ca(kiosk)) {
        schedule_retry(kiosk);
        return TRUE;
    }
    g_autoptr(GSocketConnectable) identity = g_network_address_new(host, 443);
    GTlsCertificateFlags verdict = g_tls_certificate_verify(certificate, identity, kiosk->ca);
    if (verdict != 0) {
        g_warning("refusing a certificate the server's CA did not issue (flags 0x%x)", verdict);
        // The CA may have been replaced; read it again before the next try.
        g_clear_object(&kiosk->ca);
        schedule_retry(kiosk);
        return TRUE;
    }
    webkit_network_session_allow_tls_certificate_for_host(webkit_web_view_get_network_session(view), certificate, host);
    webkit_web_view_load_uri(view, uri);
    return TRUE;
}

static gboolean on_load_failed(WebKitWebView *view, WebKitLoadEvent event, const char *uri, GError *error,
                               gpointer data) {
    (void) view;
    (void) event;
    (void) uri;
    if (!g_error_matches(error, WEBKIT_NETWORK_ERROR, WEBKIT_NETWORK_ERROR_CANCELLED))
        schedule_retry(data);
    return TRUE;
}

static gboolean on_decide_policy(WebKitWebView *view, WebKitPolicyDecision *decision, WebKitPolicyDecisionType type,
                                 gpointer data) {
    Kiosk *kiosk = data;
    (void) view;
    if (type == WEBKIT_POLICY_DECISION_TYPE_RESPONSE)
        return FALSE;
    WebKitNavigationAction *action =
        webkit_navigation_policy_decision_get_navigation_action(WEBKIT_NAVIGATION_POLICY_DECISION(decision));
    const char *uri = webkit_uri_request_get_uri(webkit_navigation_action_get_request(action));
    // New windows and other origins are refused; the console shows one site.
    if (type == WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION || !same_origin(kiosk, uri)) {
        webkit_policy_decision_ignore(decision);
        return TRUE;
    }
    return FALSE;
}

static gboolean on_context_menu(void) {
    return TRUE;
}

static void on_process_terminated(WebKitWebView *view, WebKitWebProcessTerminationReason reason, gpointer data) {
    (void) view;
    g_warning("the web process ended (reason %d); reloading", reason);
    schedule_retry(data);
}

int main(int argc, char **argv) {
    g_autofree char *origin = NULL;
    g_autofree char *ca_path = NULL;
    g_autofree char *token_path = NULL;
    GOptionEntry entries[] = {
        {"origin", 0, 0, G_OPTION_ARG_STRING, &origin, "The dashboard origin (default " DEFAULT_ORIGIN ")", "URL"},
        {"ca", 0, 0, G_OPTION_ARG_FILENAME, &ca_path, "The server's CA certificate", "FILE"},
        {"setup-token", 0, 0, G_OPTION_ARG_FILENAME, &token_path, "The first-run setup code", "FILE"},
        G_OPTION_ENTRY_NULL,
    };
    g_autoptr(GOptionContext) context = g_option_context_new("- the enzimOS Server console");
    g_option_context_add_main_entries(context, entries, NULL);
    g_autoptr(GError) error = NULL;
    if (!g_option_context_parse(context, &argc, &argv, &error)) {
        g_printerr("%s\n", error->message);
        return 2;
    }
    Kiosk kiosk = {
        .origin = origin ? g_strdup(origin) : g_strdup(DEFAULT_ORIGIN),
        .ca_path = ca_path ? g_strdup(ca_path) : g_strdup(CONSOLE_DIR "/ca.pem"),
        .token_path = token_path ? g_strdup(token_path) : g_strdup(CONSOLE_DIR "/setup-token"),
        .pairing_path = g_strdup(CONSOLE_DIR "/pairing"),
    };
    if (g_str_has_suffix(kiosk.origin, "/"))
        kiosk.origin[strlen(kiosk.origin) - 1] = '\0';

    // Nothing persists: no cookies, cache or storage survive a restart.
    g_autoptr(WebKitNetworkSession) session = webkit_network_session_new_ephemeral();
    WebKitSettings *settings = webkit_settings_new_with_settings(
        "enable-developer-extras", FALSE, "javascript-can-open-windows-automatically", FALSE, NULL);
    kiosk.view = g_object_new(WEBKIT_TYPE_WEB_VIEW, "network-session", session, "settings", settings, NULL);
    g_object_unref(settings);

    g_signal_connect(kiosk.view, "load-failed-with-tls-errors", G_CALLBACK(on_tls_error), &kiosk);
    g_signal_connect(kiosk.view, "load-failed", G_CALLBACK(on_load_failed), &kiosk);
    g_signal_connect(kiosk.view, "decide-policy", G_CALLBACK(on_decide_policy), &kiosk);
    g_signal_connect(kiosk.view, "context-menu", G_CALLBACK(on_context_menu), NULL);
    g_signal_connect(kiosk.view, "web-process-terminated", G_CALLBACK(on_process_terminated), &kiosk);
    g_signal_connect(kiosk.view, "load-changed", G_CALLBACK(on_load_changed), &kiosk);
    g_timeout_add_seconds(1, show_pairing, &kiosk);
    g_timeout_add_seconds(1, show_setup, &kiosk);
    g_timeout_add_seconds(5, show_addresses, &kiosk);

    WPEView *wpe_view = webkit_web_view_get_wpe_view(kiosk.view);
    WPEToplevel *toplevel = wpe_view_get_toplevel(wpe_view);
    if (toplevel) {
        wpe_toplevel_set_title(toplevel, "enzimOS Server");
        wpe_toplevel_fullscreen(toplevel);
    }
    retry_load(&kiosk);
    g_autoptr(GMainLoop) loop = g_main_loop_new(NULL, FALSE);
    g_main_loop_run(loop);
    return 0;
}
