// Glossary: gives every term an address (/glossary#term) and builds the A-Z rail.
import { railBody, make } from "./shell.js";

const slug = (text) =>
  text
    .toLowerCase()
    .replace(/\(.*?\)/g, "")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-|-$/g, "");

const terms = [...document.querySelectorAll(".gl-shell h3")].map((heading, index) => {
  const name = heading.textContent.trim();
  heading.id = slug(name) || `term-${index}`;
  return { name, id: heading.id };
});

const label = (text) => make("div", "rl", text);
const az = make("div", "az");
for (const letter of "ABCDEFGHIJKLMNOPQRSTUVWXYZ") {
  const first = terms.find((term) => term.name[0].toUpperCase() === letter);
  if (first) {
    const link = make("a", "", letter);
    link.href = `#${first.id}`;
    link.title = first.name;
    link.dataset.closeRail = "";
    az.append(link);
  } else az.append(make("span", "", letter));
}
railBody.append(label("Find a word"), az, label("Words"));
for (const term of [...terms].sort((a, b) => a.name.localeCompare(b.name))) {
  const link = make("a", "it", term.name);
  link.href = `#${term.id}`;
  railBody.append(link);
}
const keys = terms.find((term) => term.id === "keys");
if (keys) {
  const foot = make("div", "rf");
  const link = make("a", "it", "Keys");
  link.href = `#${keys.id}`;
  foot.append(link);
  railBody.append(foot);
}
if (location.hash)
  document.getElementById(decodeURIComponent(location.hash.slice(1)))?.scrollIntoView();
