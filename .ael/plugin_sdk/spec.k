import ael
import ael.impl
import ael.ref

ael.Operation(ref.component("plugin_sdk"), "resolve_cli_binary") {
    title = "Resolve Platform CLI Binary"
    statement = "Maps host os/arch to its optional npm package binary or MARIN_PLUGIN_BINARY override and forwards CLI arguments."
    effects = ["io"]
    errors = {
        UnsupportedPlatform = "Fails with an explicit error when the OS/arch has no matching optional package or binary."
    }
}

impl.Bind(ref.component("plugin_sdk").operation("resolve_cli_binary")) {
    code = [impl.symbol("resolveBinary")]
    verified_by = [
        impl.symbol("marin_plugin_cli_launcher::maps_supported_os_arch_pairs_to_optional_platform_packages", file="sdk/test/cli.test.mjs")
        impl.symbol("marin_plugin_cli_launcher::honors_marin_plugin_binary_override_regardless_of_platform", file="sdk/test/cli.test.mjs")
        impl.symbol("marin_plugin_cli_launcher::reports_a_clear_error_on_unsupported_platforms_or_missing_optional_packages", file="sdk/test/cli.test.mjs")
    ]
}

ael.Operation(ref.component("plugin_sdk"), "stage_docs_and_skill") {
    title = "Stage Docs, Declarations, and Agent Skill"
    statement = "Copies docs/plugins.md into the npm package alongside generated .d.ts declarations and the bundled marin-plugin-dev agent skill."
    effects = ["io"]
}

impl.Bind(ref.component("plugin_sdk").operation("stage_docs_and_skill")) {
    code = [impl.file("sdk/scripts/stage-cli.mjs"), impl.file("sdk/skills/marin-plugin-dev/SKILL.md")]
    verified_by = [
        impl.symbol("marin_plugin_cli_launcher::stages_docs_plugins_md_and_bundles_the_external_agent_skill", file="sdk/test/cli.test.mjs")
    ]
}

ael.Operation(ref.component("plugin_sdk"), "check_package_lockstep") {
    title = "Verify SDK Version Lockstep"
    statement = "Verifies sdk/package.json version and optionalDependencies match every sdk/npm/*/package.json manifest before publishing."
    effects = ["io"]
}

impl.Bind(ref.component("plugin_sdk").operation("check_package_lockstep")) {
    code = [impl.symbol("checkMetadata")]
    verified_by = [
        impl.symbol("marin_plugin_cli_launcher::verifies_platform_package_versions_and_metadata_via_stage_cli_mjs_check", file="sdk/test/cli.test.mjs")
    ]
}
