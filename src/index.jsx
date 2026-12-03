/* @refresh reload */
import { render } from "@solidjs/web";
import "./styles.css";
import App from "./App";
import { DM } from "./api/manager/api";

let savedTheme = localStorage.getItem("theme") || "blue-cyan";

// Apply the saved theme to the document element
document.documentElement.setAttribute("data-theme", savedTheme);

render(() => <App />, document.getElementById("root"));

// Download-manager state is optional startup data. Registering listeners and
// loading persisted jobs must never delay the first Solid paint.
void DM.setup();
