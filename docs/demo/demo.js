"use strict";

const scenarios = {
  full: ["The advisory reaches the shared library, downstream consumers and release records.", "ledger/deployment/release-1"],
  limited: ["The same query ran with ledger access withheld. Try filtering for ledger or inspect the source watermarks.", "core/deployment/release-1"],
  after: ["Core now resolves ed25519-dalek 2.1.1. The older artifact still carries 1.0.1, and its recorded production deployment still points to that artifact.", "core/environment/production"],
  lineage: ["The release records point back to the commit used by the build. The newer remediation commit is absent from this deployment’s lineage.", "core/pipeline/build-1"],
};
const ui = Object.fromEntries(
  ["scenarios", "story", "status", "workspace", "filter", "results", "entity-title", "entity-id",
   "path", "properties", "metadata", "capture", "raw", "watermarks"]
    .map(id => [id, document.getElementById(id)]),
);
let active = "full";
let selected;
let responses;

function append(parent, tag, value) {
  const element = document.createElement(tag);
  element.textContent = value;
  parent.append(element);
  return element;
}

function showEntity(hit, focus = false) {
  selected = hit.node.id;
  ui["entity-title"].textContent = hit.node.label;
  ui["entity-id"].textContent = selected;
  ui.path.replaceChildren();
  for (const edge of hit.path) {
    const row = append(ui.path, "li", "");
    append(row, "strong", edge.kind.replaceAll("_", " "));
    append(row, "code", "From " + edge.from);
    append(row, "code", "To " + edge.to);
    append(row, "p", edge.evidence.locator);
    append(row, "p", [edge.evidence.source, edge.evidence.method,
      edge.evidence.simulated ? "simulated record" : "source evidence"].join(" · "));
    append(row, "code", "Revision " + edge.evidence.revision);
  }
  if (!hit.path.length) append(ui.path, "li", "This entity has no path in the recorded response.");
  ui.metadata.replaceChildren();
  for (const [key, value] of Object.entries(hit.node.properties)) {
    append(ui.metadata, "dt", key);
    append(ui.metadata, "dd", String(value));
  }
  ui.properties.hidden = !ui.metadata.childElementCount;
  for (const button of ui.results.querySelectorAll("button")) {
    button.setAttribute("aria-pressed", String(button.dataset.id === selected));
  }
  if (focus && matchMedia("(max-width: 46rem)").matches) ui["entity-title"].focus();
}

function renderResults() {
  const result = responses[active];
  const term = ui.filter.value.trim().toLowerCase();
  const visible = result.matches.filter(({ node }) =>
    [node.label, node.id, node.kind].some(value => value.toLowerCase().includes(term)));
  ui.status.textContent = term
    ? `${visible.length} of ${result.matches.length} recorded results match your filter.`
    : `${result.matches.length} recorded results.`;
  if (result.truncated || result.output_limited) ui.status.textContent += " This capture contains partial results.";
  ui.results.replaceChildren();
  for (const hit of visible) {
    const item = append(ui.results, "li", "");
    const button = append(item, "button", hit.node.label);
    button.type = "button";
    button.dataset.id = hit.node.id;
    button.setAttribute("aria-pressed", String(hit.node.id === selected));
    append(button, "small", hit.node.kind.replaceAll("_", " ") + " · " + hit.node.id.split("/")[0]);
    button.addEventListener("click", () => showEntity(hit, true));
  }
}

function showScenario(name) {
  active = name;
  const result = responses[name];
  const [story, start] = scenarios[name];
  for (const button of ui.scenarios.querySelectorAll("button")) {
    button.setAttribute("aria-pressed", String(button.dataset.scenario === name));
  }
  ui.story.textContent = story;
  ui.filter.value = "";
  ui.raw.href = "./data/response-" + name + ".json";
  ui.watermarks.replaceChildren();
  for (const mark of result.freshness) {
    append(ui.watermarks, "li",
      `${mark.scope} / ${mark.partition} · generation ${mark.version} · observed ${mark.occurred_at}`);
  }
  if (result.freshness_truncated) append(ui.watermarks, "li", "The recorded freshness list was truncated.");
  renderResults();
  showEntity(result.matches.find(hit => hit.node.id === start) ?? result.matches[0]);
}

async function readJson(name) {
  const response = await fetch("./data/" + name + ".json");
  if (!response.ok) throw new Error("Recording unavailable");
  return response.json();
}

async function start() {
  const capture = await readJson("capture");
  responses = Object.fromEntries(await Promise.all(
    Object.keys(scenarios).map(async name => [name, await readJson("response-" + name)]),
  ));
  ui.capture.textContent = "Source revision " + capture.source_commit
    + " · isolated Compose fixture run · " + capture.captured_on;
  ui.scenarios.addEventListener("click", event => {
    if (event.target.dataset.scenario) showScenario(event.target.dataset.scenario);
  });
  ui.filter.addEventListener("input", renderResults);
  showScenario(active);
  ui.workspace.hidden = false;
}

start().catch(() => {
  ui.status.textContent = "The recording could not be loaded. Open this demo from a web server.";
});
