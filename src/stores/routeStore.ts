import { createStore } from "solid-js";

export const [routeHistory, setRouteHistory] = createStore<string[]>([]);
