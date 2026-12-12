"use client";

import { DashboardDialogs } from "../../../../../rust-dashboard/DashboardDialogs";
import RustProvidersPage from "../../../../../rust-dashboard/pages/RustProvidersPageClient";

export default function RustProvidersPageClient() {
  return (
    <DashboardDialogs>
      <RustProvidersPage />
    </DashboardDialogs>
  );
}
