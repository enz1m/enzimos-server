import { mount } from "svelte";
import "../lib/theme/tokens.css";
import "../lib/theme/base.css";
import "./installer.css";
import App from "./App.svelte";

mount(App, { target: document.getElementById("app")! });
