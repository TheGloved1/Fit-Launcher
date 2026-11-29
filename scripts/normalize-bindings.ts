import { readFileSync, writeFileSync } from "node:fs";

const path = process.argv[2];
if (!path) throw new Error("A bindings output path is required");

let source = readFileSync(path, "utf8");
const commandsStart = source.indexOf("export const commands = {");
const typesStart = source.indexOf("\n}\n\n/** user-defined events **/", commandsStart);
if (commandsStart < 0 || typesStart < 0) {
  throw new Error("Unable to locate generated command section");
}

const commandBodyStart = commandsStart + "export const commands = {".length;
const commandBody = source
  .slice(commandBodyStart, typesStart)
  .replace(/\/\*\*[\s\S]*?\*\/\n/g, "");
const firstCommand = commandBody.indexOf("async ");
const commandPrefix = commandBody.slice(0, firstCommand);
const commandText = commandBody.slice(firstCommand);
const rawBlocks = commandText.split(/(?=^async )/m);
if (firstCommand < 0 || rawBlocks.length < 2 || commandPrefix + rawBlocks.join("") !== commandBody) {
  throw new Error("Unable to parse generated command section");
}
const blocks = rawBlocks.map((block) =>
  block.endsWith("},\n") ? block : `${block},\n`,
);

blocks.sort((left, right) => {
  const leftName = left.match(/async (\w+)\(/)?.[1] ?? left;
  const rightName = right.match(/async (\w+)\(/)?.[1] ?? right;
  return leftName.localeCompare(rightName);
});

source =
  source.slice(0, commandBodyStart) +
  commandPrefix +
  blocks.map((block, index) =>
    index === blocks.length - 1 ? block.replace(/,\n$/, "") : block,
  ).join("") +
  source.slice(typesStart);

source = source.replace(
  /return \{ data: (.*), status: "ok" \};/g,
  'return { data: $1, status: "ok" };',
);
source = source.replace(
  /return \{ status: "ok", data: (.*) \};/g,
  'return { data: $1, status: "ok" };',
);
source = source.replace(
  /return \{ error: (.*), status: "error" \};/g,
  'return { error: $1, status: "error" };',
);
source = source.replace(
  /return \{ status: "error", error: (.*) \};/g,
  'return { error: $1, status: "error" };',
);

source = source.replace(
  /TAURI_INVOKE\("([^"]+)", \{ ([^{}]*) \}\)/g,
  (_match, command: string, args: string) => {
    const sortedArgs = args
      .split(", ")
      .sort((left, right) => left.localeCompare(right))
      .join(", ");
    return `TAURI_INVOKE("${command}", { ${sortedArgs} })`;
  },
);

source = source.replace(
  /(apply: [\s\S]*?=> \(\{\n)[\s\S]*?(\n\s*\}\),\n\s*get:)/g,
  "$1\t\t\t\t\t\temit: (arg: any) => window.emit(name, arg),\n\t\t\t\t\t\tlisten: (arg: any) => window.listen(name, arg),\n\t\t\t\t\t\tonce: (arg: any) => window.once(name, arg),$2",
);

source = source.replace(/[ \t]+$/gm, "");

writeFileSync(path, source);
