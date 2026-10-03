//! Opt-in installed plug-in metadata checks; discovery stays in scanner children.

use float_plugin::{PluginBackend, Vst3Backend, cached_vst3_descriptor};

#[test]
fn installed_products_keep_names_and_roles_in_verified_cache() {
    let Some(paths) = std::env::var_os("FLOAT_INSTALLED_PRODUCT_BUNDLES") else {
        return;
    };
    for path in std::env::split_paths(&paths) {
        let plugins = Vst3Backend.scan(std::slice::from_ref(&path));
        assert!(
            !plugins.is_empty(),
            "installed product scan failed: {}",
            path.display()
        );
        for plugin in plugins {
            let cached =
                cached_vst3_descriptor(&plugin.plugin_id.id).expect("verified product metadata");
            assert_eq!(cached.name, plugin.name);
            assert_eq!(cached.capability, plugin.capability);
            assert!(!cached.name.contains(['/', '\\']));
            println!(
                "{}: {:?} ({})",
                cached.name, cached.capability, cached.plugin_id.id
            );
        }
    }
}
