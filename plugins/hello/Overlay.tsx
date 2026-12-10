import { host, mount, signal, View, Text } from "nsh";
import { Marin } from "@marin/host";

Marin.attach(host.params.marin as string);
const state = signal(Marin.state());
Marin.on("state", (next) => state.set(next));

function Overlay() {
  return (
    <View class="flex-1 items-end justify-start p-6" style={{ pointerEvents: "box-none" }}>
      <View class="rounded-xl bg-black/60 px-4 py-2">
        <Text class="text-2xl font-bold text-white">{() => state().title || "marin"}</Text>
        <Text class="text-sm text-neutral-300">{() => state().service?.name ?? ""}</Text>
      </View>
    </View>
  );
}

mount(() => <Overlay />);
