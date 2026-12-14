import { Marin, type FilterScope, type SettingValues } from "@marin/host";

const NEUTRAL = { brightness: 0, contrast: 100, saturation: 100, gamma: 1 };

function apply(settings: SettingValues) {
  if (!settings.active) {
    Marin.setFilters([]);
    return;
  }
  const params = {
    brightness: Number(settings.brightness ?? NEUTRAL.brightness),
    contrast: Number(settings.contrast ?? NEUTRAL.contrast),
    saturation: Number(settings.saturation ?? NEUTRAL.saturation),
    gamma: Number(settings.gamma ?? NEUTRAL.gamma),
  };
  // marin skips a neutral plane itself; an all-neutral spec is dropped here so the filter meter stays quiet.
  const neutral = (Object.keys(NEUTRAL) as (keyof typeof NEUTRAL)[]).every((k) => params[k] === NEUTRAL[k]);
  Marin.setFilters(neutral ? [] : [{ name: "color", params, scope: (settings.scope ?? "playback") as FilterScope }]);
}

apply(Marin.settings());
Marin.on("settings", apply);

Marin.registerCommand({ id: "color.toggle", label: "色調補正を切り替える" }, () => {
  const active = !Marin.settings().active;
  Marin.setSettings({ active });
  Marin.notify(active ? "色調補正: オン" : "色調補正: オフ");
});

Marin.registerCommand({ id: "color.reset", label: "色調補正を標準に戻す" }, () => {
  Marin.setSettings(NEUTRAL);
  Marin.notify("色調補正: 標準に戻しました");
});
