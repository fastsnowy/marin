import { Marin, type FilterSpec, type SettingValues } from "@marin/host";

function filters(settings: SettingValues): FilterSpec[] {
  const lgd = String(settings.lgd ?? "");
  if (lgd === "") return [];
  return [
    {
      name: "delogo",
      params: {
        lgd,
        logoIndex: Number(settings.logo_index),
        strength: Number(settings.strength),
        offsetX: Number(settings.offset_x),
        offsetY: Number(settings.offset_y),
      },
    },
  ];
}

Marin.setFilters(filters(Marin.settings()));
Marin.on("settings", (settings) => Marin.setFilters(filters(settings)));
