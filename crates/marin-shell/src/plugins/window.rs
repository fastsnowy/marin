//! Plugin windows (`Marin.openWindow`): each a top-level marin window whose view runs the plugin's
//! `window.<id>.js` in its own VM (`Plugin::open_view`). They close with the plugin, and open again
//! from the new bundle when it is replaced (an update, or a `marin-plugin dev` rebuild). Main thread
//! only, except `open` and `close`, which hop there.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use marin_plugins::{Plugin, Surface, View};
use nsh_engine::HostChannel;

use super::host;
use crate::windows::{self, AppOptions, AppView, Screen, WindowSpec};

/// An open plugin window: its plugin as it was opened, so a replaced plugin is noticed.
struct Open {
    plugin: Arc<Plugin>,
    id: String,
    kind: &'static str,
}

thread_local! {
    static OPEN: RefCell<Vec<Open>> = const { RefCell::new(Vec::new()) };
}

/// The window kind of `plugin`'s window `id`. Kinds are `&'static`; each distinct one is kept once.
fn kind(plugin: &str, id: &str) -> &'static str {
    static KINDS: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let name = format!("plugin:{plugin}/{id}");
    let mut kinds = KINDS.lock().unwrap();
    if let Some(k) = kinds.get(name.as_str()) {
        return k;
    }
    let k: &'static str = Box::leak(name.into_boxed_str());
    kinds.insert(k);
    k
}

struct PluginWindow {
    plugin: Arc<Plugin>,
    id: String,
    kind: &'static str,
    view: View,
}

impl Screen for PluginWindow {
    fn spec(&self) -> WindowSpec {
        let entry = self.plugin.manifest.windows.iter().find(|w| w.id == self.id);
        let (w, h) = entry.map_or((420, 560), |e| e.size());
        WindowSpec {
            kind: self.kind,
            title: entry.map_or_else(|| self.id.clone(), |e| e.title.clone()),
            size: (f64::from(w), f64::from(h)),
            min_size: (200., 200.),
            keeps_app: false,
            hidden_title: false,
            standard_title_bar: true,
            own_caption: false,
        }
    }

    fn options(&self, options: &mut AppOptions) {
        options.host = self.view.host.clone();
        options.limits = self.view.limits;
        options.data_dir = self.view.data_dir.clone();
    }

    fn load(&self, view: &AppView, _host: &HostChannel) {
        if let Err(e) = view.set_theme_overrides(Some(&super::views::theme())) {
            println!("plugins: theme: {e}");
        }
        view.load(self.view.bundle.clone().into());
    }

    fn closed(&self) {
        OPEN.with_borrow_mut(|o| o.retain(|w| w.kind != self.kind));
        println!("plugins: closed {} window {}", self.plugin.manifest.id, self.id);
    }
}

/// Opens window `id` of plugin `plugin`, or brings it forward.
pub fn open(plugin: String, id: String) {
    windows::on_main(move || open_now(&plugin, &id));
}

fn open_now(plugin: &str, id: &str) {
    let kind = kind(plugin, id);
    if windows::raise(kind) {
        return;
    }
    let Some(p) = host().and_then(|h| h.plugin(plugin)) else { return };
    match p.open_view(Surface::Window(id.to_owned())) {
        Ok(view) => {
            OPEN.with_borrow_mut(|o| o.push(Open { plugin: p.clone(), id: id.to_owned(), kind }));
            windows::set_default_on_top(kind, p.manifest.windows.iter().any(|w| w.id == id && w.always_on_top));
            windows::open(PluginWindow { plugin: p, id: id.to_owned(), kind, view });
            println!("plugins: opened {plugin} window {id}");
        }
        Err(e) => {
            println!("plugins: window {plugin}/{id} does not open: {e}");
            p.record_error(format!("window {id}: {e}"));
        }
    }
}

/// Floats window `id` of plugin `plugin` above others, or stops it; while it is closed, from the
/// next time it opens.
pub fn set_always_on_top(plugin: &str, id: &str, on_top: bool) {
    println!("plugins: window {plugin}/{id} always_on_top={on_top}");
    windows::set_on_top(kind(plugin, id), on_top);
}

/// What the user or the plugin chose for window `id` of plugin `plugin`, if anything.
pub fn always_on_top(plugin: &str, id: &str) -> Option<bool> {
    windows::chosen_on_top(kind(plugin, id))
}

/// Closes window `id` of plugin `plugin` if it is open.
pub fn close(plugin: String, id: String) {
    windows::close(kind(&plugin, &id));
}

/// Follows the plugin list: windows of plugins turned off or removed close; those of a replaced
/// plugin open again from its new bundle while it still declares them.
pub fn sync() {
    let Some(host) = host() else { return };
    let listing = host.listing();
    let stale: Vec<(String, String, &'static str, bool)> = OPEN.with_borrow(|open| {
        open.iter()
            .filter_map(|w| {
                let id = &w.plugin.manifest.id;
                let enabled = listing.plugins.iter().any(|p| p.enabled && &p.id == id);
                let current = host.plugin(id);
                if enabled && current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &w.plugin)) {
                    return None;
                }
                let reopen = enabled && current.is_some_and(|c| c.manifest.windows.iter().any(|e| e.id == w.id));
                Some((id.clone(), w.id.clone(), w.kind, reopen))
            })
            .collect()
    });
    for (plugin, id, kind, reopen) in stale {
        OPEN.with_borrow_mut(|o| o.retain(|w| w.kind != kind));
        windows::close(kind);
        if reopen {
            open(plugin, id);
        }
    }
}
