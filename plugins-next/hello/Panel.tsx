import { host, mount, signal, View, Text } from "nsh";
import { Marin, type PlayerState } from "@marin/host";

Marin.attach(host.params.marin as string);
const player = signal(Marin.player());
Marin.on("player", (state) => player.set(state as PlayerState));

function Panel() {
  return (
    <View class="flex-1 gap-2 p-4 bg-neutral-900">
      <Text class="text-lg font-semibold text-white">Hello パネル</Text>
      <Text class="text-neutral-300">{() => `局: ${player().service || "未選局"}`}</Text>
      <Text class="text-neutral-300">{() => `番組: ${player().title || "-"}`}</Text>
      <View role="button" onPress={() => Marin.notify("パネルから通知")} class="rounded-lg bg-blue-600 px-4 py-2">
        <Text class="text-white">通知する</Text>
      </View>
    </View>
  );
}

mount(() => <Panel />);
