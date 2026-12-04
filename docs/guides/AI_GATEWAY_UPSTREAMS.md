# AI gateways as RedRouter upstreams

In the Rust dashboard, pick the gateway under **Provider type**, then choose the API protocol and enter the gateway's credential. The same fields are available through `PUT /api/admin/providers/{connection-id}`. Use one connection for each native protocol you want to call.

| Provider type | API base | Model name sent upstream | Credential |
| --- | --- | --- | --- |
| `openrouter` | Default `https://openrouter.ai/api/v1` | OpenRouter model ID such as `openai/gpt-4.1` | OpenRouter API key, Bearer |
| `vercel-ai-gateway` | Default `https://ai-gateway.vercel.sh/v1` | `provider/model` from the Vercel catalog | AI Gateway API key, Bearer |
| `requesty` | Default `https://router.requesty.ai/v1` | A managed model ID, `provider/model`, or `policy/{name}` | Requesty API key, Bearer for Chat and Responses, `x-api-key` for Messages |
| `cloudflare-ai-gateway` | Supply `https://api.cloudflare.com/client/v4/accounts/{account-id}/ai/v1` | `author/model` from the Cloudflare catalog | Cloudflare account API token, Bearer |
| `litellm` | Supply the self-hosted proxy base, such as `https://litellm.example.com/v1` | The model name exposed by that LiteLLM deployment | LiteLLM proxy key, Bearer |

Choose `openai` for Chat Completions, `openai-responses` for Responses, or `anthropic` for Messages. A base ending in `/v1` gets the suffix for that protocol. Leaving the protocol on `auto` picks Chat for a base URL or detects the protocol from a complete endpoint. An explicit full endpoint is kept as provided. On an existing gateway account, omitting the URL keeps the stored endpoint. Send a new base or full URL with the new protocol if you want to switch endpoints.

The RedRouter model address adds the provider type to the name the upstream expects. For example, `vercel-ai-gateway/anthropic/claude-sonnet-4.6` sends `anthropic/claude-sonnet-4.6` to Vercel. A LiteLLM deployment that exposes `company-chat` uses `litellm/company-chat` in a RedRouter request.

```json
{
  "provider": "vercel-ai-gateway",
  "protocol": "openai-responses",
  "api_key": "<Vercel AI Gateway API key>"
}
```

Cloudflare requests for third-party models use the account's default gateway. Workers AI models and named gateway selection require the `cf-aig-gateway-id` header and are outside this preset. Cloudflare's older `/compat` route uses different authentication. Unified Billing credits are managed with Cloudflare. LiteLLM is a self-hosted inference proxy; its local keys and cost tracking do not create a shared provider balance.

The available protocols depend on the upstream model or deployment, even when the gateway publishes all three endpoints. A local HTTP contract fixture can verify the URL, credential header, body, stream and fallback. Provider availability, entitlements and billing require a separate live check against the configured account.

## Verification

| Gateway | Configuration | Local HTTP mock | Live account |
| --- | --- | --- | --- |
| OpenRouter | Default base and protocol selection | Chat JSON/SSE, tools, Responses JSON, Messages JSON | Pending |
| Vercel AI Gateway | Default base and protocol selection | Chat JSON/SSE, tools, Responses JSON, Messages JSON | Pending |
| Requesty | Default base and protocol selection | Chat JSON/SSE, tools, Responses JSON, Messages JSON | Pending |
| Cloudflare AI Gateway | Account REST base and protocol selection | Chat JSON/SSE, tools, Responses JSON, Messages JSON | Pending |
| LiteLLM | Deployment base and protocol selection | Chat JSON/SSE, tools, Responses JSON, Messages JSON | Pending |

The `gateway_presets` tests check endpoint construction, credential headers, model IDs, both Chat response modes, terminal usage, and incremental tool arguments. A combo falls back from a mock OpenRouter 429 to mock Requesty and emits one tool call. A separate local check closed the upstream stream after emitting the first tool fragment. The router delivered that fragment once and never contacted the fallback.

- [OpenRouter API reference](https://openrouter.ai/docs/api_reference/overview)
- [Vercel AI Gateway APIs](https://vercel.com/docs/ai-gateway/sdks-and-apis)
- [Requesty Chat](https://docs.requesty.ai/api-reference/endpoint/chat-completions-create), [Responses](https://docs.requesty.ai/api-reference/endpoint/responses-create), and [Messages](https://docs.requesty.ai/api-reference/endpoint/messages-create)
- [Cloudflare REST API](https://developers.cloudflare.com/ai-gateway/usage/rest-api/) and [Unified Billing](https://developers.cloudflare.com/ai-gateway/features/unified-billing/)
- [LiteLLM supported endpoints](https://docs.litellm.ai/docs/supported_endpoints)
