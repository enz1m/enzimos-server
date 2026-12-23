import { mount } from "svelte";
import "./lib/theme/tokens.css";
import "./lib/theme/base.css";
import Demo from "./Demo.svelte";
import { useAssets } from "./lib/api/client";
import { answerDemoCalls } from "./demo-disks";

answerDemoCalls();

// The catalogue's own logos and screenshots, from the enzimos-server-apps
// checkout beside this repository.
const icons = import.meta.glob("../../../enzimos-server-apps/apps/*/icon.svg", { query: "?url", import: "default", eager: true }) as Record<string, string>;
const shots = import.meta.glob("../../../enzimos-server-apps/apps/*/screenshots/*.webp", { query: "?url", import: "default", eager: true }) as Record<string, string>;
if (!Object.keys(icons).length) throw new Error("The demo needs a checkout of enzimos-server-apps beside this repository.");
const shotsOf = (id: string) => Object.keys(shots).filter((k) => k.includes(`/apps/${id}/`)).sort().map((k) => shots[k]);
useAssets({
  icon: (id) => icons[`../../../enzimos-server-apps/apps/${id}/icon.svg`] ?? "",
  screenshot: (id, index) => shotsOf(id)[index] ?? "",
});
export const screenshotCount = (id: string) => shotsOf(id).length;

// Real pages with sample data, for screenshots and design review.
// `?screen=setup|login|code|overview` and `?theme=light|dark`.
const params = new URLSearchParams(location.search);
const theme = params.get("theme");
if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;

mount(Demo, { target: document.getElementById("app")!, props: { screen: params.get("screen") ?? "overview" } });
