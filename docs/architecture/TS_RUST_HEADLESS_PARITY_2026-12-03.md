# RedRouter: TypeScript → Rust, telas, API headless e MCP

O inventário compara o legado TypeScript `525a71de4ac25968d0a25e52eeb1b09cc21c6e92` com o daemon e o dashboard Rust. O primeiro levantamento foi feito em 2026-12-03, no checkout `6eb03dd7`. A matriz registra o estado observado por operação, incluindo resultados de validações locais posteriores.

**Atualização em 2026-12-04.** O Track AC passou localmente com o mesmo combo em Chat, Messages e Responses, incluindo JSON, streaming, fallback, rotação compartilhada e um combo importado do legado. Request logs, resumo e explicação passaram por HTTP em SQLite, PostgreSQL 17.9 e RedDB 1.48.3, inclusive após reabrir o controle. Os testes de cotas remotas confirmaram o ID de conta em rotas diretas. A exportação gerenciada de uso passou em SQLite, PostgreSQL 18.6 e RedDB 1.48.4 no commit `5151d0b4`. A [auditoria de backend](REMOTE_BACKEND_PARITY_AUDIT.md) registra os cenários e as pendências.

## Escopo e método

O inventário reproduzível [LEGACY_RUST_PARITY_INVENTORY.md](LEGACY_RUST_PARITY_INVENTORY.md) contém **todas as 106 entradas de navegação histórica** e **todos os 803 arquivos de rota API** do commit legado. O [JSON completo](../../config/upstream/legacy-rust-parity.json) inclui caminho antigo, métodos detectados, rota Rust com mesmo caminho ou remapeamento mecânico `/api/v1` → `/v1`, além de 149 arquivos de executores, 16 de catálogo de provedores, 169 módulos DB, 222 migrações e 271 serviços de primeira camada. O [inventário de executores](LEGACY_EXECUTOR_PARITY.md) detalha 142 aliases explícitos em 81 grupos de módulos. Essas listas cobrem o universo de origem; um arquivo, alias ou caminho não equivale a uma feature concluída.

O destino tem **38 páginas SPA** em `rust-dashboard/routes.ts` e **326 caminhos literais** em `rust/red-routerd/src/lib.rs`. Entre as 106 entradas legadas, **43 URLs seguem sem destino SPA, 61 correspondem a uma página Rust e 2 são links externos**. Entre as rotas antigas, 156 têm candidato com o mesmo caminho, 42 têm candidato por remapeamento `/api/v1` → `/v1` e 605 exigem investigação manual, incluindo APIs redesenhadas, consolidadas e internas. A análise estática ajuda a localizar os contratos. Rotas montadas dinamicamente ficam fora da contagem de literais.

## Matriz de capacidades

“Parcial” significa implementação Rust concreta com lacuna conhecida ou equivalência ainda não demonstrada. As 15 frentes seguem [RUSTIFY_MIGRATION_QUEUE.md](RUSTIFY_MIGRATION_QUEUE.md), cujas frases antigas devem ser verificadas contra o código antes de virarem tarefas. O [checkpoint anterior](RUSTIFY_OPEN_WORK.md) descreve Track AC antes da validação local de `mixed_protocol_combos.rs`.

| Frente histórica | Rust / HTTP hoje | Tela atual e lacuna principal |
| --- | --- | --- |
| 1. Provedores compatíveis, caminhos e descoberta | CRUD, nós, headers, testes e descoberta têm APIs Rust; provedores sem conexão e detalhes de presets/transporte seguem abertos. | `providers`, `models`; equivalência de todos os campos e provedores não certificada. |
| 2. Modelos, aliases, parâmetros e capacidades | Catálogo, modelos customizados, aliases, regras e metadados têm implementação; limites e dialetos legados ainda têm pendências no checkpoint. | `models`; comparar edição, visibilidade, atualização e configurações por modelo. |
| 3. Prioridades, grupos, filas e limites de conta | Roteamento, pools, cotas e resiliência existem; equivalência das políticas e persistência remota dependem de testes por operação. | `providers`, `resilience`, `combos`; não há visão separada de rankings/free tiers. |
| 4. OAuth, sessões e executores | Implementações por provedor e importadores existem; 142 aliases legados não podem ser aceitos por simples presença no catálogo. A renovação e a rotação OAuth foram exercitadas com duas réplicas em SQLite, PostgreSQL e RedDB, com um provedor HTTP simulado. | Modal de OAuth/importação em `providers`; testar cada tipo com credenciais reais e concorrência. |
| 5. Cutover de credenciais, políticas, configuração e contadores | Importadores Rust recusam ou arquivam variantes não representadas; adoção de combos legados existe. Gastos anteriores ao cutover e decisões de rejeição exigem reconciliação. | Gestão distribuída entre `providers`, `keys`, `combos`, `legacy-usage`; falta ensaio integral em cópia de dados reais. |
| 6. Organizações, acesso, OIDC e provisionamento | API de tenants, bindings, usuários, tokens e OIDC existe; portal tenant e MFA legado têm decisões/gaps documentados. | `organizations`, `oidc`, `access-tokens`; aliases de usuários e papéis não provam fluxo equivalente. |
| 7. Cotas, reservas, combos, fallback e resiliência | Gateway e testes de combo entre protocolos existem. Cotas de tokens e gastos e pools legados passaram em PostgreSQL e RedDB em cenários locais. A prévia dos modelos por chave usa o catálogo de cotas de `/v1/models`. | `budgets`, `quota-share`, `combos`, `resilience`; validar as demais políticas por operação. |
| 8. Navegação, onboarding e settings | Existem 38 páginas, com `setup`, `settings` e `mcp`. Ainda há 43 URLs sem destino SPA. | Restaurar tarefas reais por trás das URLs e testar suas operações. |
| 9. Analytics, preços, logs, timeline e diagnóstico | Uso, pricing, breakdown e explicação têm APIs. Request logs e resumos passaram pelo mesmo teste HTTP nos três bancos. | `usage`, `pricing`, `request-log`, `legacy-usage`; faltam telas próprias para timeline, conversas, console, proxy, utilização, cache/combo health e route trace. |
| 10. Webhooks, exports e relatórios | APIs e telas de webhooks e destinos de uso existem. A exportação gerenciada de uso passou nos três bancos. Exportação do audit log segue em trilha própria. | `webhooks`, `usage-sinks`; validar entrega, retry, idempotência e formato em cada backend. |
| 11. Imagem, áudio, vídeo, busca, arquivos e batches | Rotas `/v1` Rust para as famílias principais estão registradas. Arquivos e batches passaram pelo mesmo teste HTTP em SQLite, PostgreSQL e RedDB. Também há diferenças de transporte e custo em mídia. | `playground` tem mídia. `/dashboard/batch` e `/dashboard/batch/files` usam diretamente as APIs Rust para operações de arquivo e batches JSONL. |
| 12. Playground, descoberta e tradução | Playground, catálogo e tradução têm interface e chamam as APIs Rust. O histórico de conversas do Playground é persistido por identidade na API de gestão. | `playground` lista, continua e exclui conversas do servidor, com opção explícita de importar o histórico antigo do navegador. |
| 13. Cache, compressão e economia | A API e a SPA configuram gatilho por tokens, modo por combo e limiar de compactação. Perfis personalizados, modos adaptativos e alguns motores ainda estão pendentes. | `compression`; 17 URLs antigas de otimização/cache não têm página própria, inclusive cache e cache de mídia. |
| 14. MCP, A2A, memória, skills e guardrails | O MCP de gestão anuncia 62 ferramentas e recusa 34 nomes legados. Configuração, reinício HTTP e auditoria têm API de gestão. | `mcp` expõe configuração, catálogo e auditoria. Também existem `a2a`, `memory`, `skills` e `guardrails`. |
| 15. Agentes, bridges, Conductor, orquestração e plugins | Rotas e módulos Rust existem para essas famílias; o painel de orquestração é uma adaptação com diferenças documentadas. | `acp-agents`, `cloud-agents`, `conductor`, `orchestration`, `plugins`; CLI code/agents e agent bridge não têm tela correspondente. |

A lista completa de URLs ausentes, com área, grupo e origem, fica no inventário gerado. Algumas funções do legado foram excluídas por decisão anterior de mantenedor (MITM/agent bridge associado, evals, chaos, traffic inspector e partes do CLI). Essas decisões devem ser confirmadas como escopo do produto antes de fechar a migração. O inventário inclui as URLs excluídas entre as 43 quando aplicável.

## Verificação do modo headless

O daemon **pode subir sem SPA**: `rust/red-routerd/src/main.rs` só chama `router_with_spa` quando `RED_ROUTER_SPA_DIR` está definido. A API de gestão aceita Bearer de administrador, token CLI autorizado, chave com escopo de gestão ou sessão OIDC conforme a rota (`control_plane.rs::management_scope` e `authorized_actor`). O dashboard Rust é um cliente HTTP de `/api/...` e `/v1/...`; a maioria das ações de negócio já está organizada em `rust-dashboard/api/`. Portanto existe uma arquitetura headless real, inclusive sem login no navegador.

**A comprovação de paridade por API segue em aberto.** As 803 rotas históricas exigem aceite contrato a contrato e 43 URLs de UI seguem sem destino. O aceite coteja cada operação histórica com o endpoint e método Rust, autenticação e escopo, payload e erro, resultado persistido, funcionamento headless e teste de restart ou concorrência quando houver estado.

Para o requisito de bancos, a [auditoria de backend remoto](REMOTE_BACKEND_PARITY_AUDIT.md) registra os fluxos já validados e os bloqueios em PostgreSQL e RedDB, incluindo renovação OAuth, sincronização de catálogo, cadastro manual de proxies de saída e pools de cotas legados. O Rust também serve as assinaturas de feeds de proxies por API nos três bancos, com atualização coordenada entre réplicas. O objetivo do produto é manter o SQLite para uso standalone e oferecer as mesmas operações duráveis nos dois backends remotos.

## Verificação do MCP

Há **dois contratos MCP distintos** em Rust:

1. MCP de gestão: `/api/mcp/stream`, `/api/mcp/sse`, `/api/mcp/stdio`, `/api/mcp/tools`, status, auditoria e `POST /api/mcp/restart` para sessões HTTP/SSE. `mcp_server.rs` implementa `initialize`, `tools/list` e `tools/call`; `mcp_stdio.rs` faz a ponte de stdio. Os catálogos estáticos somam **62 ferramentas** (15 + 18 + 10 + 18). Há testes HTTP de sessão, transporte, autenticação e chamadas em `rust/red-routerd/tests/cases/mcp_server.rs`.
2. MCP por chave: `/v1/mcp` (também `/api/v1/mcp`), com **10 ferramentas** de descoberta, cotas, uso e gestão restrita de chaves. `mcp_key_server.rs` exige chave Bearer e restringe o peer a loopback, seguindo o contrato legado local; seus testes estão em `tests/cases/mcp_key_server.rs`.

`mcp_server.rs` recusa explicitamente **34 nomes legados** (RTK mining, Radar, Notion, Obsidian e corpus local). A ferramenta `omniroute_sync_pricing` usa a fonte configurada na instância e exige acesso administrativo. Prompts e resources seguem ausentes no MCP de gestão. A auditoria de chamadas usa a autoridade selecionada, com schema para SQLite, PostgreSQL e RedDB. Uma falha de leitura da auditoria retorna HTTP 503. O ensaio de cutover da auditoria histórica para os bancos remotos continua pendente.

Os nomes individuais das 62 ferramentas de gestão, 10 ferramentas por chave e 34 recusas estão no objeto `mcp` do [inventário JSON](../../config/upstream/legacy-rust-parity.json).

## Operações verificadas e próximos bloqueios

| Operação legada | Contrato Rust | Evidência local |
| --- | --- | --- |
| Executar combinações com contingência e rotacionar contas | `POST /v1/chat/completions`, `POST /v1/messages` e `POST /v1/responses` | `mixed_protocol_combos.rs` cobre JSON, streaming, fallback, rotação e combo importado. |
| Registrar e pesquisar tentativas de roteamento | `GET /api/admin/request-log`, resumo e explicação | O mesmo cenário HTTP passou em SQLite, PostgreSQL 18.6 e RedDB 1.48.4. |
| Aplicar cotas de tokens e gastos | Gateway de inferência e API de limites por modelo | `remote_native_quota_gateway` confirmou admissão e atribuição, em JSON e streaming, em PostgreSQL 18.6 e RedDB 1.48.4. |
| Compartilhar pools de cotas legados | `/api/quota`, `/v1/chat/completions` e modelos `qtSd/…` | O cenário HTTP passou em SQLite, PostgreSQL 18.6 e RedDB 1.48.10. Duas réplicas liquidaram consumo no mesmo contador, e uma segunda chave recebeu 429 quando o pool esgotou. |
| Sincronizar preços e aplicar a prioridade na cobrança | `/api/pricing/sync`, `/api/admin/model-catalog/refresh` e `/api/admin/pricing` | SQLite, PostgreSQL 18.6 e RedDB 1.48.10 passaram com fontes HTTP locais. API e ledger confirmaram a prioridade por campo entre LiteLLM, models.dev e ajustes do operador. |
| Aplicar exclusões de modelos por provedor | `GET/PUT /api/admin/providers/{id}/model-rules` | O mesmo teste HTTP passou em SQLite, PostgreSQL 18.6 e RedDB 1.48.4, com roteamento direto, aliases, combos e alterações concorrentes entre instâncias. |
| Entregar e repetir exportações gerenciadas de uso | `/api/usage-sinks` e worker de entregas | `sqlite_managed_usage_export` e `remote_managed_usage_export` passaram em SQLite, PostgreSQL 18.6 e RedDB 1.48.4. |
| Enviar, recuperar e excluir arquivos e batches | `/v1/files`, `/v1/batches`, `/dashboard/batch` e `/dashboard/batch/files` | Os testes diretos e no navegador passaram em SQLite, PostgreSQL 18.6 e RedDB 1.48.10. O navegador verificou upload, downloads, retry com erro HTTP registrado, cancelamento e limpeza. A API também cobriu recuperação sem repetir um item interrompido. |
| Salvar, reabrir e excluir o histórico do Playground | `/api/admin/playground/sessions` e `/dashboard/playground` | Os testes HTTP e de navegador passaram em SQLite, PostgreSQL 18.6 e RedDB 1.48.10. A API verificou concorrência, isolamento e anexos. A SPA verificou importação do navegador, reabertura após recarregar, continuação e exclusão. |
| Configurar e inspecionar MCP | `GET/PUT /api/settings/mcp` e `GET /api/mcp/{status,tools}` | O contrato headless cobre configuração, catálogo, sessão e autorização. |
| Reiniciar sessões MCP HTTP | `POST /api/mcp/restart` | `mcp_audit_parity.rs` verifica abertura de sessão depois de reiniciar, rejeição de sessão anterior, estado desativado e recusa para stdio. |
| Consultar auditoria de ferramentas MCP | `GET /api/mcp/audit` e `GET /api/mcp/audit/stats` | O mesmo teste HTTP passa em SQLite, PostgreSQL 18.6 e RedDB 1.48.4 com filtros, paginação, escopos e persistência após reabrir as conexões. |

A ponte `red-routerd mcp-stdio` também passou como subprocesso em SQLite, com heartbeat, chamada autenticada e auditoria. Em SSE, uma sessão aberta foi encerrada pelo reinício e suas entradas continuaram disponíveis.

O fluxo da SPA foi exercitado no Edge em modo de desenvolvimento, conectado ao daemon SQLite real. O teste abriu `/dashboard/audit/mcp`, fez login, consultou o catálogo, alterou a configuração, filtrou uma chamada autenticada e verificou que reiniciar as sessões preserva a linha de auditoria.

## Ordem de fechamento

1. Transformar o JSON de 803 rotas e as 106 telas em um ledger por **operação**: antiga rota/ação → nova rota/ação, métodos, escopos, payloads, persistência e teste. Registrar explicitamente substituição ou retirada decidida; não usar igualdade de caminhos como aceite.
2. Fechar primeiro as funções usadas no tráfego real e sem SPA: traduções pendentes, provedores/contas, combos/cutover, quotas e observabilidade. O teste local `mixed_protocol_combos.rs` já cobre os três protocolos. A homologação de provedores requer clientes e contas reais em ambiente descartável.
3. Dar a cada tela necessária uma operação HTTP equivalente, começando pelas 43 URLs sem destino. Identificar as tarefas que merecem página, consolidar as demais e remover links para funções retiradas. Testar o fluxo por HTTP puro e depois pela SPA.
4. Levar as operações duráveis a SQLite, PostgreSQL e RedDB com o mesmo contrato observável. A exportação do audit log continua entre as próximas pendências.
5. Fechar MCP por nome de ferramenta e por backend: cada ferramenta antiga servida, retirada por decisão explícita ou recusada com razão; testar HTTP/stdio, autenticação, escopo, reinício e trilha de auditoria.

Cada evidência neste documento se limita aos cenários exercitados. A homologação de provedores externos e a execução integral do cutover exigem dados e credenciais de um ambiente de teste próprio.
