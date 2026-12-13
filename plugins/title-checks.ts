// Not a plugin: `tsc -p plugins` fails if any line marked @ts-expect-error stops being an error,
// so this file pins that the declarations of the title API catch misuse.
import { Marin } from "@marin/host";

Marin.provideTitleNormalizer((title) => (title.startsWith("x") ? { series: Marin.normalizeTitle(title).key } : null));
Marin.provideTitleNormalizer(async () => ({ episode: "#1" }));
// @ts-expect-error a title normalizer returns TitleParts, not a string
Marin.provideTitleNormalizer((title) => title);
// @ts-expect-error normalizeTitle's episode may be null
const episode: string = Marin.normalizeTitle("作品 #1").episode;
