import type { UsagePricingSnapshot } from "./pricingSnapshot";

export interface SupplierCharge {
  source: "openrouter-response";
  usd: string;
  generationId?: string;
}

/** Only call with a response from the route that actually served the request. */
export function responseCharge(provider: unknown, body: unknown): SupplierCharge | undefined {
  if (provider !== "openrouter" || !body || typeof body !== "object") return;
  const {usage, id} = body as {usage?: {cost?: unknown}; id?: unknown};
  const value = usage?.cost;
  if (typeof value !== "number" && typeof value !== "string") return;
  const raw = String(value);
  const match = /^(0|[1-9]\d{0,11})(?:\.(\d{1,18}))?(?:e-(\d{1,2}))?$/i.exec(raw);
  if (!match) return;
  const digits = match[1] + (match[2] ?? "");
  const point = match[1].length - Number(match[3] ?? 0);
  const usd = point <= 0 ? "0." + "0".repeat(-point) + digits : digits.slice(0, point) + (point < digits.length ? "." + digits.slice(point) : "");
  if (!/^(0|[1-9]\d{0,11})(\.\d{1,18})?$/.test(usd)) return;
  return {source: "openrouter-response", usd, ...(typeof id === "string" && id.length > 0 && id.length <= 200 ? {generationId:id} : {})};
}

// The ledger's nullable JSON column already follows the durable outbox through
// retries. Keep its original wire representation for rows without a receipt.
export function packPricing(pricing: UsagePricingSnapshot | null | undefined, charge?: SupplierCharge) {
  if (charge) return JSON.stringify({...pricing, supplierCharge:charge});
  return pricing ? JSON.stringify(pricing) : null;
}

export function unpackPricing(raw: unknown): {pricingSnapshot: UsagePricingSnapshot | null; supplierCharge?: SupplierCharge} {
  const stored = typeof raw === "string" ? JSON.parse(raw) : null;
  if (stored && Object.hasOwn(stored,"supplierCharge")) {
    const {supplierCharge, ...prices} = stored;
    return {pricingSnapshot:Object.keys(prices).length ? prices : null, supplierCharge};
  }
  return {pricingSnapshot:stored};
}
