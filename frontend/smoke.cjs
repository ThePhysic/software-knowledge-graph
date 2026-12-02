// Run against a populated local demo with Playwright Chromium installed.
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || "playwright");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const assert = require("node:assert/strict");

async function main() {
  const url = new URL(process.env.GRAPH_DEMO_URL || "http://127.0.0.1:8787");
  assert(["127.0.0.1", "localhost", "[::1]"].includes(url.hostname), "local demo required");
  const spec=await fetch(new URL("/openapi.json",url),{redirect:"error"});
  assert.equal((await spec.json()).info.title,"Software Knowledge Graph","expected local graph API");
  const tokens = JSON.parse(readFileSync(join(__dirname,"..",".lab","tokens.json"),"utf8"));
  const browser = await chromium.launch({headless:true});
  try {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", err => errors.push(err.message));
    await page.goto(url.href);
    await page.getByLabel("Access token").fill(tokens.full);
    await page.getByRole("button",{name:"Connect",exact:true}).click();
    await page.getByLabel("Find an entity").fill("ledger");
    await page.getByRole("button",{name:"Search",exact:true}).click();
    const result = page.locator('.entity[data-id*="/artifact/"]').first();
    await result.click();
    const selectedId=await result.getAttribute("data-id");
    assert((await page.locator("#identity").textContent()).includes(selectedId));
    await page.getByRole("button",{name:"Explore",exact:true}).click();
    await page.locator(".result summary").first().click();
    await page.locator(".result[open] ol li code").first().waitFor();
    assert(await page.locator("#diagram canvas").isVisible());
    assert((await page.locator("#freshness li").count())>0);
    await page.getByRole("button",{name:"Disconnect",exact:true}).click();
    assert(!await page.locator("#workspace").isVisible());
    assert.equal(await page.locator("#token").inputValue(),"");
    assert.deepEqual(errors,[]);
    console.log("Explorer connected, searched, inspected a neighborhood and its evidence, showed freshness, and disconnected.");
  } finally { await browser.close(); }
}
main().catch(err=>{console.error(err.message);process.exitCode=1;});

