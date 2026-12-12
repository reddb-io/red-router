"use client";
import { createContext, useContext, useEffect, useState, type ReactNode } from "react";
import { routableAnchor, type NavigationSeam } from "../../src/core/navigation";
export const NavigationContext = createContext<NavigationSeam | undefined>(undefined);
export function useNavigation() { return useContext(NavigationContext); }
export interface NavigationScopeProps extends NavigationSeam {
  /** Content whose in-app links are activated through the injected seam. */
  children?: ReactNode;
}
export function NavigationScope({ navigate, resolve, owns, children }: NavigationScopeProps) {
  const [active, setActive] = useState(false); useEffect(() => setActive(true), []);
  return <NavigationContext value={{ navigate, resolve, owns }}><div data-navigation-scope data-navigation-active={active ? "" : undefined} className="contents" onClick={event => {
    const anchor = routableAnchor(event.nativeEvent, event.currentTarget, owns);
    if (!anchor) return; event.preventDefault(); navigate(anchor.getAttribute("href")!, event.nativeEvent);
  }}>{children}</div></NavigationContext>;
}
