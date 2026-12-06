import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const dist = fileURLToPath(new URL("../dist", import.meta.url));

for (const file of readdirSync(dist)) {
  if (!file.endsWith(".d.ts")) continue;
  const fullPath = join(dist, file);
  let text = readFileSync(fullPath, "utf8");
  text = text.replace(/(from\s+"\.\/[^"]+)\.ts"/g, '$1.js"');
  if (file === "types.d.ts") {
    text = text.replace(
      /^(type Node(?:Util|Url)Module = typeof import\("node:(?:util|url)"\);)$/gm,
      "// @ts-ignore: resolved only when @types/node is installed\n$1",
    );
  }
  writeFileSync(fullPath, text);
}
