import { mount } from "svelte";
import "./lib/theme/tokens.css";
import "./lib/theme/base.css";
import Kit from "./Kit.svelte";

// `?theme=light|dark` pins the mode for screenshots; otherwise the system decides.
const theme = new URLSearchParams(location.search).get("theme");
if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;

mount(Kit, { target: document.getElementById("app")! });
