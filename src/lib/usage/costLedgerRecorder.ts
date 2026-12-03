/**
 * usage/costLedgerRecorder.ts — wire the per-request cost ledger into the
 * existing cost-recording call sites (RIC-741 / M3 D2).
 *
 * The chat core already computes `estimatedCost` via `calculateCost` and
 * records it against the key via `recordCost`. To make every call traceable to
 * provider/model/token/unit-price/amount, this module captures the full
 * breakdown at the same point and appends it to the ledger. It is a pure
 * additive best-effort side-effect: never throws, never blocks the response.
 *
 * KISS: no new pipeline — the existing `calculateCost` resolution is reused;
 * this module only snapshots the inputs that were already in hand.
 *
 * @module usage/costLedgerRecorder
 */

import { recordLedgerEntrySafe, type CostLedgerEntry } from "@/lib/db/costLedger";
import { logger } from "@/shared/utils/logger";
import { getPricingForModel } from "@/lib/db/settings/pricing";
import {
  getLoggedInputTokens,
  getLoggedOutputTokens,
  getReasoningTokens,
  getPromptCacheReadTokens,
  getPromptCacheCreationTokens,
} from "./tokenAccounting";
import { snapshotModelPricing, type UsagePricingSnapshot } from "./pricingSnapshot";
import { getCodexFastCostMultiplier } from "./costCalculator";
import { toNumber } from "@/shared/utils/numeric";
import { serializeAttributionTags } from "@/shared/constants/attribution";

export interface CostLedgerRecorderInput {
  supplierCharge?: CostLedgerEntry["supplierCharge"];
  apiKeyId: string | null | undefined;
  provider: string | null | undefined;
  model: string | null | undefined;
  tokens: unknown;
  amountUsd: number;
  serviceTier?: string | null;
  success?: boolean;
  timestamp?: string;
  requestId?: string | null;
  budgetRecovery?: CostLedgerEntry["budgetRecovery"];
  /** Who the call was for; stored on the row (never prompt text). */
  attribution?: {
    endUser?: string | null;
    tags?: readonly string[] | null;
    sessionId?: string | null;
  } | null;
}

/**
 * Record a completed call into the cost ledger, resolving unit prices from the
 * same pricing source `calculateCost` uses (best-effort, no pricing row → 0).
 * Fire-and-forget: safe to call without awaiting; never throws.
 */
export async function recordLedgerFromCost(input: CostLedgerRecorderInput): Promise<void> {
  if (!input?.apiKeyId) return;
  const timestamp = input.timestamp || new Date().toISOString();
  let pricingSnapshot: UsagePricingSnapshot | null = null;
  let pricingKnown = false;
  let unitPriceInput = 0;
  let unitPriceOutput = 0;
  try {
    if (input.provider && input.model) {
      const pricing = await getPricingForModel(input.provider, input.model);
      if (pricing) {
        pricingKnown = true;
        pricingSnapshot = snapshotModelPricing(pricing, timestamp,
          getCodexFastCostMultiplier(input.provider, input.model, input.serviceTier));
        unitPriceInput = toNumber(pricing.input);
        unitPriceOutput = toNumber(pricing.output);
      }
    }
  } catch (error) {
    logger.error(
      { err: error, module: "cost-ledger" },
      "Unit price lookup failed; retaining the known cost event"
    );
  }
  recordLedgerEntrySafe({
    apiKeyId: input.apiKeyId,
    provider: input.provider || "unknown",
    model: input.model || "unknown",
    tokensInput: getLoggedInputTokens(input.tokens),
    tokensOutput: getLoggedOutputTokens(input.tokens),
    tokensReasoning: getReasoningTokens(input.tokens),
    tokensCacheRead: getPromptCacheReadTokens(input.tokens),
    tokensCacheCreation: getPromptCacheCreationTokens(input.tokens),
    pricingKnown,
    pricingSnapshot,
    supplierCharge: input.supplierCharge,
    unitPriceInput,
    unitPriceOutput,
    amountUsd: Math.max(0, Number.isFinite(input.amountUsd) ? input.amountUsd : 0),
    serviceTier: input.serviceTier || "standard",
    success: input.success !== false,
    timestamp,
    requestId: input.requestId ?? null,
    budgetRecovery: input.budgetRecovery,
    endUser: input.attribution?.endUser ?? null,
    tags: serializeAttributionTags(input.attribution?.tags),
    sessionId: input.attribution?.sessionId ?? null,
  });
}
