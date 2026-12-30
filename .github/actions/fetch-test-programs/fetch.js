// One connection in a hundred is slow or stands still, on a machine whose others are
// fast. So what isn't there after eight seconds is fetched once more beside the first
// try, and the first whole one counts.
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const { INPUT_PATH: to, RUNNER_TEMP } = process.env;
const home = `${RUNNER_TEMP}/../_actions/actions/download-artifact`;
const official = `${home}/${fs.readdirSync(home).find((name) => !name.includes("."))}/dist/index.js`;

let running = 0;
const start = (folder) => {
  const env = { ...process.env, INPUT_PATH: folder, "INPUT_SKIP-DECOMPRESS": "false" };
  const one = spawn(process.execPath, [official], { env, stdio: "inherit" });
  running += 1;
  // One that is left would hold up the end of this step.
  process.on("exit", () => one.kill("SIGKILL"));
  one.on("exit", (code) => {
    running -= 1;
    if (code === 0) fs.renameSync(folder, to);
    if (code === 0 || running === 0) process.exit(code ?? 1);
  });
};
// At its time limit too this process ends by itself, and so ends its tries.
["SIGINT", "SIGTERM"].forEach((signal) => process.on(signal, () => process.exit(1)));
start(`${to}.first`);
setTimeout(start, 8000, `${to}.second`);
