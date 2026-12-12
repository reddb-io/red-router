"use client";

import { DashboardDialogs } from "../../../../../rust-dashboard/DashboardDialogs";
import RustCombosPage from "../../../../../rust-dashboard/pages/RustCombosPageClient";

export default function RustCombosPageClient() {
  return (
    <DashboardDialogs>
      <RustCombosPage />
    </DashboardDialogs>
  );
}
