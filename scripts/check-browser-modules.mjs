// Link browser modules without running application code or requiring a DOM.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { SourceTextModule } from "node:vm";

async function check(edition, directories) {
  const assets = new Map();
  for (const directory of directories) {
    for (const file of readdirSync(directory).filter(name => name.endsWith(".js"))) {
      const identifier = "/assets/" + file;
      // Enterprise mounts its managed-device implementation on the Core route.
      if (assets.has(identifier) && file !== "review-proof.js") {
        throw new Error("Duplicate browser asset " + identifier);
      }
      const source = readFileSync(join(directory, file), "utf8");
      assets.set(identifier, new SourceTextModule(source, { identifier }));
    }
  }
  for (const module of assets.values()) {
    if (module.status !== "unlinked") continue;
    await module.link((specifier, referrer) => {
      const target = specifier.startsWith("./") ? "/assets/" + specifier.slice(2) : specifier;
      if (!assets.has(target)) throw new Error(referrer.identifier + ": unresolved import " + specifier);
      return assets.get(target);
    });
  }
  console.log(edition + ": linked " + assets.size + " modules.");
}

const core = "crates/app/assets";
await check("Community", [core]);
if (existsSync("enterprise/assets")) await check("Enterprise", [core, "enterprise/assets"]);
