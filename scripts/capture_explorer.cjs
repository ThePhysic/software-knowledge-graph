// Capture the actual explorer for a populated, local post-remediation fixture.
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || "playwright");
const { readFileSync } = require("node:fs");
const { resolve } = require("node:path");
const assert = require("node:assert/strict");

async function main() {
  const [tokensPath, output] = process.argv.slice(2);
  const url = new URL(process.env.GRAPH_DEMO_URL || "http://127.0.0.1:8787");
  assert(["127.0.0.1", "localhost", "[::1]"].includes(url.hostname), "use a loopback demo");
  const tokens = JSON.parse(readFileSync(tokensPath, "utf8"));
  const browser = await chromium.launch();
  try {
    const page = await browser.newPage({ viewport: { width: 1360, height: 900 }, deviceScaleFactor: 1.5 });
    await page.route("**/*", route => new URL(route.request().url()).origin === url.origin
      ? route.continue() : route.abort());
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));

    async function connect(token) {
      await page.goto(url.href);
      await page.getByLabel("Access token").fill(token);
      await page.getByRole("button", { name: "Connect", exact: true }).click();
      await page.locator("#workspace").waitFor();
      assert.equal(await page.locator("#token").inputValue(), "");
    }

    async function explore(term, id, operation, depth) {
      await page.getByLabel("Find an entity").fill(term);
      await page.getByRole("button", { name: "Search", exact: true }).click();
      await page.locator(`.entity[data-id="${id}"]`).click();
      await page.locator("#op").selectOption(operation);
      await page.getByLabel("Depth").fill(String(depth));
      await page.getByRole("button", { name: "Explore", exact: true }).click();
      await page.locator("#diagram canvas").waitFor();
    }

    async function screenshot(name) {
      const pageText = await page.locator("body").innerText();
      for (const token of Object.values(tokens)) assert(!pageText.includes(token));
      await page.screenshot({ path: resolve(output, name + ".png"), animations: "disabled" });
    }

    await connect(tokens.full);
    await explore("RUSTSEC-2022-0093", "advisories/security_finding/RUSTSEC-2022-0093", "exposure", 9);
    await page.waitForFunction(() => document.querySelector("#status").textContent.startsWith("29 results"));
    await screenshot("explorer-exposure");
    await page.locator("#results summary").filter({ hasText: "Production · environment · 4 hops" }).first().click();
    const evidence = page.locator("#results .result[open]");
    assert.match(await evidence.innerText(), /simulated artifact inventory/);
    await evidence.screenshot({ path: resolve(output, "explorer-evidence.png"), animations: "disabled" });

    await explore("core deployment", "core/deployment/release-1", "lineage", 6);
    await page.waitForFunction(() => document.querySelector("#status").textContent.startsWith("6 results"));
    await screenshot("explorer-lineage");

    await connect(tokens.limited);
    await explore("RUSTSEC-2022-0093", "advisories/security_finding/RUSTSEC-2022-0093", "exposure", 9);
    assert(!await page.locator("#results").getByText(/ledger/i).count());
    await page.locator("details").filter({ has: page.getByText("Source freshness", { exact: true }) }).locator("summary").click();
    assert(!await page.locator("#freshness").getByText(/ledger/i).count());
    await screenshot("explorer-restricted");
    assert.deepEqual(errors, []);
    console.log("Captured four verified screenshots from the loopback explorer.");
  } finally {
    await browser.close();
  }
}

main().catch(error => {
  console.error(error.message);
  process.exitCode = 1;
});
