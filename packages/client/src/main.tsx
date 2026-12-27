import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { recordPageLoad } from "./api";
import "./index.css";

recordPageLoad();

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>
);
