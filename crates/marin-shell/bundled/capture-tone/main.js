import * as rt from "nsh:rt";
import { setup } from "nsh:rt";
import { Marin } from "@marin/host";

//#region \0nsh-app
(0, rt.target)?.("0.9.0");
setup(null, null, null, null, "{\"id\":null,\"name\":null,\"version\":null,\"build\":null,\"development\":false}");

//#endregion
//#region tone.ts
const NEUTRAL = {
	brightness: 0,
	contrast: 100,
	saturation: 100,
	gamma: 1,
	sharpness: 0
};
function toneOf(settings) {
	const read = (key) => typeof settings[key] === "number" ? settings[key] : NEUTRAL[key];
	return {
		brightness: read("brightness"),
		contrast: read("contrast"),
		saturation: read("saturation"),
		gamma: read("gamma"),
		sharpness: read("sharpness")
	};
}
/** The capture-only filters for `tone`; a neutral part adds none. */
function filtersOf(tone) {
	const filters = [];
	const { brightness, contrast, saturation, gamma, sharpness } = tone;
	if (brightness !== 0 || contrast !== 100 || saturation !== 100 || gamma !== 1) filters.push({
		name: "color",
		params: {
			brightness,
			contrast,
			saturation,
			gamma
		},
		scope: "capture"
	});
	if (sharpness > 0) filters.push({
		name: "sharpen",
		params: { amount: sharpness },
		scope: "capture"
	});
	return filters;
}

//#endregion
//#region main.ts
const apply = (settings) => Marin.setFilters(filtersOf(toneOf(settings)));
apply(Marin.settings());
Marin.on("settings", apply);

//#endregion