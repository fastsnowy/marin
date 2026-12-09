import { host, mount, signal, View, Text } from "nsh";
import { Marin, type PlayerState } from "@marin/host";

Marin.attach(host.params.marin as string);
const player = signal(Marin.player());
Marin.on("player", (state) => player.set(state as PlayerState));

function Overlay() {
  return (
    <View class="flex-1 items-end justify-start p-6" style={{ pointerEvents: "box-none" }}>
      <View class="rounded-xl bg-black/60 px-4 py-2">
        <Text class="text-2xl font-bold text-white">{() => player().title || "marin"}</Text>
        <Text class="text-sm text-neutral-300">{() => player().service}</Text>
      </View>
    </View>
  );
}

mount(() => <Overlay />);
