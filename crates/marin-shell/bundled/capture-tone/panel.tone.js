import * as rt from "nsh:rt";
import { append, component, element, insert, prop, setup, text } from "nsh:rt";
import { host, mount, signal } from "nsh";
import { Slider } from "nsh/base";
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

//#endregion
//#region Panel.tsx
Marin.attach(host.params.marin);
const tone = signal(toneOf(Marin.settings()));
Marin.on("settings", (settings) => tone.set(toneOf(settings)));
function set(values) {
	tone.set({
		...tone(),
		...values
	});
	Marin.setSettings({ ...values });
}
function Row(props) {
	const shown = () => (props.format ?? String)(tone()[props.field]);
	return (() => {
		const __nsh_hv0 = element("view");
		prop(__nsh_hv0, "class", "gap-1");
		const __nsh_hv1 = element("view");
		prop(__nsh_hv1, "class", "flex-row justify-between");
		const __nsh_hv2 = element("text");
		prop(__nsh_hv2, "class", "text-sm text-foreground");
		insert(__nsh_hv2, () => props.label);
		const __nsh_hv3 = element("view");
		prop(__nsh_hv3, "role", "button");
		prop(__nsh_hv3, "onPress", () => set({ [props.field]: NEUTRAL[props.field] }));
		const __nsh_hv4 = element("text");
		prop(__nsh_hv4, "class", "text-sm text-muted-foreground");
		insert(__nsh_hv4, shown);
		append(__nsh_hv3, __nsh_hv4);
		append(__nsh_hv1, __nsh_hv2);
		append(__nsh_hv1, __nsh_hv3);
		append(__nsh_hv0, __nsh_hv1);
		insert(__nsh_hv0, component(Slider, {
			get min() {
				return props.min;
			},
			get max() {
				return props.max;
			},
			get step() {
				return props.step ?? 1;
			},
			get value() {
				return tone()[props.field];
			},
			class: "h-5 w-full justify-center",
			indicatorClass: "h-1.5 rounded-full bg-muted",
			rangeClass: "rounded-full bg-primary",
			thumbClass: "size-4 rounded-full bg-foreground",
			onChange: (e) => set({ [props.field]: e.value })
		}));
		return __nsh_hv0;
	})();
}
function Panel() {
	return (() => {
		const __nsh_hv5 = element("view");
		prop(__nsh_hv5, "class", "flex-1 gap-4 p-4 bg-background");
		const __nsh_hv6 = element("text");
		prop(__nsh_hv6, "class", "text-sm text-muted-foreground");
		const __nsh_hv7 = text("プレビューと保存するキャプチャに反映します。再生中の映像は変わりません。値を押すと既定に戻ります。");
		append(__nsh_hv6, __nsh_hv7);
		const __nsh_hv8 = element("view");
		prop(__nsh_hv8, "role", "button");
		prop(__nsh_hv8, "onPress", () => set(NEUTRAL));
		prop(__nsh_hv8, "class", "rounded-lg bg-muted px-4 py-2 items-center");
		const __nsh_hv9 = element("text");
		prop(__nsh_hv9, "class", "text-foreground");
		const __nsh_hv10 = text("すべて既定に戻す");
		append(__nsh_hv9, __nsh_hv10);
		append(__nsh_hv8, __nsh_hv9);
		append(__nsh_hv5, __nsh_hv6);
		append(__nsh_hv5, __nsh_hv8);
		insert(__nsh_hv5, [
			component(Row, {
				label: "明るさ",
				field: "brightness",
				min: -100,
				max: 100
			}),
			component(Row, {
				label: "コントラスト",
				field: "contrast",
				min: 0,
				max: 200,
				format: (v) => `${v}%`
			}),
			component(Row, {
				label: "彩度",
				field: "saturation",
				min: 0,
				max: 200,
				format: (v) => `${v}%`
			}),
			component(Row, {
				label: "ガンマ",
				field: "gamma",
				min: .5,
				max: 2,
				step: .05,
				format: (v) => v.toFixed(2)
			}),
			component(Row, {
				label: "シャープネス",
				field: "sharpness",
				min: 0,
				max: 300,
				format: (v) => `${v}%`
			})
		], __nsh_hv8);
		return __nsh_hv5;
	})();
}
mount(() => component(Panel, {}));

//#endregion