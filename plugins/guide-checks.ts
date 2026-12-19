// TypeScript contract checks for programme guide navigation and reservation commands/actions.
import { Marin } from "@marin/host";

Marin.run({ type: "command", command: "guide-prev-day" });
Marin.run({ type: "command", command: "guide-next-day" });
Marin.run({ type: "command", command: "open-guide-date-jump" });
Marin.run({ type: "command", command: "toggle-guide-reserved" });
Marin.run({ type: "command", command: "toggle-guide-reservations" });

// @ts-expect-error unknown guide command
Marin.run({ type: "command", command: "guide-jump-week" });

Marin.run({ type: "seekGuide", atMs: 1_797_768_000_000 });
Marin.run({ type: "seekGuide", atMs: 1_797_768_000_000, networkId: 32736, serviceId: 1024 });
Marin.run({ type: "seekGuide", networkId: 32736, serviceId: 1024, eventId: 11718 });

// @ts-expect-error atMs must be a number
Marin.run({ type: "seekGuide", atMs: "2026-12-22" });
// @ts-expect-error seekGuide rejects unknown fields
Marin.run({ type: "seekGuide", atMs: 0, unknownField: true });

const guide = Marin.state().guide;
if (guide) {
  guide.band satisfies string;
  guide.topMs satisfies number;
  guide.reservedOnly satisfies boolean;
  guide.reservationsOpen satisfies boolean;
  guide.dateJumpOpen satisfies boolean;
  guide.selectedNetworkId satisfies number | null | undefined;
  guide.selectedServiceId satisfies number | null | undefined;
  guide.selectedEventId satisfies number | null | undefined;
}
