import { host, mount, signal, View, Text } from "nsh";
import { Marin } from "@marin/host";

Marin.attach(host.params.marin as string);
const state = signal(Marin.state());
Marin.on("state", (next) => state.set(next));
Marin.registerCommand({ id: "hello.panel-ping", label: "パネルに通知させる" }, () => Marin.notify("パネルです"));

function Panel() {
  return (
    <View class="flex-1 gap-2 p-4 bg-background">
      <Text class="text-lg font-semibold text-foreground">Hello パネル</Text>
      <Text class="text-muted-foreground">{() => `局: ${state().service?.name ?? "未選局"}`}</Text>
      <Text class="text-muted-foreground">{() => `番組: ${state().program?.name ?? state().title ?? "-"}`}</Text>
      <View role="button" onPress={() => Marin.notify("パネルから通知")} class="rounded-lg bg-primary px-4 py-2">
        <Text class="text-primary-foreground">通知する</Text>
      </View>
    </View>
  );
}

mount(() => <Panel />);
