import { mount } from "svelte";
import "./lib/theme/tokens.css";
import "./lib/theme/base.css";
import Demo from "./Demo.svelte";

// Real pages with sample data, for screenshots and design review.
// `?screen=setup|login|code|overview` and `?theme=light|dark`.
const params = new URLSearchParams(location.search);
const theme = params.get("theme");
if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;

mount(Demo, { target: document.getElementById("app")!, props: { screen: params.get("screen") ?? "overview" } });
