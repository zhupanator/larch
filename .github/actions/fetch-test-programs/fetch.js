// One connection in a hundred is slow or stands still, on a machine whose others are
// fast. So a file that isn't there after eight seconds is fetched once more beside the
// first try, and the first whole one counts.
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const { INPUT_PATTERN, INPUT_PATH: to, RUNNER_TEMP } = process.env;
const [, prefix, parts = ""] = INPUT_PATTERN.match(/^([^@]+)(?:@\((.+)\))?$/);
const home = `${RUNNER_TEMP}/../_actions/actions/download-artifact`;
const official = `${home}/${fs.readdirSync(home).find((name) => !name.includes("."))}/dist/index.js`;

const fetch = (part) => new Promise((resolve, reject) => {
  const tries = [];
  const start = () => {
    const folder = `${to}.${part}${tries.length}`;
    const env = { ...process.env, INPUT_PATTERN: prefix + part, INPUT_PATH: folder, "INPUT_SKIP-DECOMPRESS": "false" };
    const one = spawn(process.execPath, [official], { env, stdio: "inherit" });
    tries.push(one);
    // One that is left would hold up the end of this step.
    process.on("exit", () => one.kill("SIGKILL"));
    one.on("exit", (code) => {
      if (tries.won) return;
      one.failed = code !== 0;
      if (one.failed) return tries.every((each) => each.failed) && reject(new Error(`no ${prefix}${part}`));
      tries.won = true;
      clearTimeout(second);
      tries.forEach((each) => each.kill("SIGKILL"));
      // Nothing is there if the run has no such file: rust-test-programs looks.
      if (fs.existsSync(folder)) fs.readdirSync(folder).forEach((name) => fs.renameSync(`${folder}/${name}`, `${to}/${name}`));
      resolve();
    });
  };
  const second = setTimeout(start, 8000);
  start();
});

fs.mkdirSync(to, { recursive: true });
Promise.all(parts.split("|").map(fetch)).then(() => process.exit(0), (error) => {
  console.log(`::warning::${error.message}`);
  process.exit(1);
});
