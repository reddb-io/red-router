"use client";
import { createContext, useContext } from "react";
import type { ControlSize } from "../../src/core/control-size";

export const ControlSizeReactContext = createContext<ControlSize | undefined>(undefined);

export function useControlSizeContext(): ControlSize | undefined {
  return useContext(ControlSizeReactContext);
}
