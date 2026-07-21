import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import App from "./App";

vi.mock("../components/Widget", () => ({
  Widget: () => <div data-testid="widget-stub" />,
}));

describe("App", () => {
  it("renders the Widget", () => {
    render(<App />);
    expect(screen.getByTestId("widget-stub")).toBeInTheDocument();
  });
});
