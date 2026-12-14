import { Marin, type FilterScope, type SettingValues } from "@marin/host";

function apply(settings: SettingValues) {
  const lgd = String(settings.lgd ?? "");
  if (!settings.active || !lgd) {
    Marin.setFilters([]);
    return;
  }
  const params = { lgd, logoIndex: Number(settings.logo_index ?? 0), strength: Number(settings.strength ?? 100) };
  Marin.setFilters([{ name: "delogo", params, scope: (settings.scope ?? "all") as FilterScope }]);
}

apply(Marin.settings());
Marin.on("settings", apply);

Marin.registerCommand({ id: "delogo.toggle", label: "ロゴ消しを切り替える" }, () => {
  const settings = Marin.settings();
  if (!settings.lgd) {
    Marin.notify("ロゴファイルが未設定です。設定 → プラグイン → ロゴ消し で選んでください", "warn");
    return;
  }
  Marin.setSettings({ active: !settings.active });
  Marin.notify(settings.active ? "ロゴ消し: オフ" : "ロゴ消し: オン");
});
