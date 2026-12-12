import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";

const root = process.cwd();
const read = (file: string) => readFileSync(join(root, file), "utf8");
const manifest = JSON.parse(read("design-system.manifest.json"));
const lock = JSON.parse(read("design-system.lock.json"));

function files(directory: string, prefix = ""): string[] {
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const name = prefix + entry.name;
    return entry.isDirectory() ? files(join(directory, entry.name), `${name}/`) : [name];
  });
}

test("DS styles are pinned and byte-identical, including self-hosted fonts and licenses", () => {
  assert.equal(manifest.source, "reddb-io/design-system");
  assert.match(manifest.revision, /^[0-9a-f]{40}$/);
  assert.equal(lock.revision, manifest.revision);
  assert.equal(lock.producerRevision, manifest.producerRevision);
  assert.equal(lock.version, manifest.version);
  const actual = files(join(root, manifest.dest)).sort();
  assert.deepEqual(actual, Object.keys(lock.files).sort());
  for (const file of actual) {
    const hash = createHash("sha256")
      .update(readFileSync(join(root, manifest.dest, file)))
      .digest("hex");
    assert.equal(hash, lock.files[file], file);
  }
  for (const family of ["space-grotesk", "jetbrains-mono"]) {
    assert.ok(actual.includes(`assets/fonts/${family}-variable.woff2`));
    assert.match(read(`${manifest.dest}/licenses/${family}-OFL.txt`), /SIL OPEN FONT LICENSE/);
  }
});

test("the local React package exposes the selected Kit modules and no Svelte runtime", () => {
  const pkg = JSON.parse(read(`${manifest.dest}/package.json`));
  const rootPkg = JSON.parse(read("package.json"));
  assert.equal(manifest.framework, "react");
  assert.equal(rootPkg.devDependencies[pkg.name], "file:" + manifest.dest);
  assert.equal(rootPkg.devDependencies["@base-ui/react"], pkg.dependencies["@base-ui/react"]);
  for (const module of Object.keys(manifest.include)) {
    const entry = pkg.exports["./" + module]?.default;
    assert.ok(entry && lock.files[entry.slice(2)], module);
  }
  assert.ok(Object.keys(lock.files).every((file) => !file.includes(".svelte")));
  for (const dep of ["svelte", "layerchart", "@sveltejs/vite-plugin-svelte"]) {
    assert.equal(rootPkg.devDependencies[dep], undefined);
    assert.equal(pkg.dependencies[dep], undefined);
  }
});

test("dashboard adapters delegate behavior to the upstream React components", () => {
  const source = [read("rust-dashboard/components.tsx"), read("rust-dashboard/Icon.tsx")].join(
    "\n"
  );
  for (const component of manifest.include.base) {
    assert.ok(source.includes("Kit." + component), component);
    assert.ok(lock.files["kits/base/react/src/" + component + ".tsx"], component);
  }
  assert.match(
    read("rust-dashboard/ActivityHeatmap.tsx"),
    /@reddb-io\/design-system\/data\/Heatmap/
  );
  assert.match(read("rust-dashboard/SignInScreen.tsx"), /<Card\s/);
});

test("application styles and density stay enabled", () => {
  assert.deepEqual(manifest.styles, ["application"]);
  const css = read("rust-dashboard/dashboard.css");
  assert.match(css, /vendor\/styles\/application\.css/);
  assert.match(css, /@source .*vendor\/kits/);
  assert.doesNotMatch(css, /globals\.css|material-symbols|fumadocs/);
  assert.match(read("src/app/globals.css"), /vendor\/styles\/application\.css/);
  assert.match(read("src/app/layout.tsx"), /data-theme="application"/);
  assert.match(read("src/app/layout.tsx"), /data-density="comfortable"/);
});

test("provider logos are build inputs, not installed production dependencies", () => {
  const pkg = JSON.parse(read("package.json"));
  const npmLock = JSON.parse(read("package-lock.json"));
  for (const field of ["dependencies", "optionalDependencies", "peerDependencies"]) {
    assert.equal(pkg[field]?.["@lobehub/icons"], undefined);
    assert.equal(pkg[field]?.["@lobehub/ui"], undefined);
    assert.equal(pkg[field]?.["@pierre/theme"], undefined);
  }
  assert.ok(pkg.devDependencies["@lobehub/icons"]);
  assert.equal(npmLock.packages["node_modules/@lobehub/icons"].dev, true);
  assert.deepEqual(npmLock.packages[""].dependencies, pkg.dependencies);
  assert.deepEqual(npmLock.packages[""].devDependencies, pkg.devDependencies);
  assert.match(read("next.config.mjs"), /transpilePackages:.*"@lobehub\/icons"/);
});

test("Rust dashboard screens use shared design-system controls", () => {
  const sources = files(join(root, "rust-dashboard")).filter((name) => name.endsWith(".tsx"));
  for (const source of sources) {
    if (source === "components.tsx") continue;
    const content = read("rust-dashboard/" + source);
    assert.doesNotMatch(content, /\bwindow\.(?:confirm|prompt|alert)\(/, source);
    assert.doesNotMatch(content, /material-symbols-outlined/, source);
    const controls = Array.from(
      content.matchAll(
        /<(?:button|input|select|textarea|table|thead|caption|tr|th|td|details|summary|dialog|fieldset|legend|label|progress|meter)\b[^>]*>/gs
      )
    );
    if (source === "main.tsx") {
      assert.equal(controls.length, 1, "the area rail uses its own Kit item");
      const railButton = content.split("<button")[1]?.split("</button>")[0];
      assert.ok(
        railButton?.includes("className={rail.item()}"),
        "the native control uses the rail contract"
      );
    } else {
      assert.deepEqual(
        controls.map(([element]) => element),
        [],
        source
      );
    }
  }
});
