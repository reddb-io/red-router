"use client";

import { DashboardDialogs } from "../../../../../rust-dashboard/DashboardDialogs";
import RustApiManagerPage from "../../../../../rust-dashboard/pages/RustApiManagerPageClient";

export default function RustApiManagerPageClient() {
  return (
    <DashboardDialogs>
      <RustApiManagerPage />
    </DashboardDialogs>
  );
}
