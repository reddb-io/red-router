# Avaliação inicial da arquitetura Rust do RedRouter

Data: 2026-12-03; validação atualizada em 2026-12-04. Escopo: código do branch `codex/remote-backend-parity`. Esta avaliação separa estrutura comprovável no código de prontidão de produção, que exige testes de carga, falha e clientes reais.

## Veredito

O daemon tem uma base útil: a API roda sem a SPA (`lib.rs::router` e `router_with_spa`), há tradutores de protocolos separados, um ledger de uso com reservas e testes de gateway com upstreams simulados. A maior dívida arquitetural está na **persistência distribuída**. O tipo `Database` abstrai SQLite/PostgreSQL e RedDB, mas 51 módulos fonte acessam `sql_pool()` diretamente e a inicialização de 35 grupos de schema permanece no bloco SQLite. Assim, o backend selecionado não determina sozinho se uma feature funciona. Há gates visíveis e pelo menos um fallback silencioso confirmado: a ausência de `redrouter_proxy_settings` no PostgreSQL faz a tentativa seguir direta, sem proxy.

Não é seguro declarar o RedRouter pronto para produção remota ou 100% equivalente ao TypeScript. Também não é preciso recomeçar a migração: o trabalho mais eficiente é fechar uma operação durável por vez, com o mesmo contrato HTTP e de concorrência nos três backends.

## Evidências que sustentam o diagnóstico

| Área | Evidência no código | Consequência |
| --- | --- | --- |
| API headless | `lib.rs::router` existe separadamente de `router_with_spa`; `main.rs` só monta a SPA quando configurada. | O servidor pode funcionar sem navegador; a paridade de todas as ações por API ainda requer teste de contrato. |
| Limites de revisão | `control_plane.rs` tem 21.126 linhas, `lib.rs` 17.647 e `storage.rs` 7.907 neste checkout. | Mudanças de backend e protocolo atravessam arquivos centrais grandes, aumentando risco de regressão e de gates esquecidos. |
| Abstração de armazenamento | `storage.rs::Database` tem `Sql`, `Remote` e `Embedded`; `sql_pool()` devolve `None` no RedDB. Busca estática encontrou 51 módulos Rust com chamadas a `sql_pool()`. | Cada chamada precisa de contrato explícito para o RedDB; não basta o schema existir. |
| Inicialização | A linha de base de `storage.rs` continha 106 instruções em 35 grupos dentro do bloco `Backend::Sqlite`, conforme o [audit detalhado](REMOTE_BACKEND_PARITY_AUDIT.md). O patch moveu logs de requisição e outbox de uso desse bloco. | PostgreSQL e RedDB ainda podem ter recursos da UI e da API sem persistência funcional. |
| Exportação de uso | O patch atual habilita o worker e o outbox no PostgreSQL; o teste descartável passou para leitura do ledger, lease, commit e dispatch. `supports_audit_sink_leases()` e o leitor remoto ainda não oferecem o mesmo contrato no RedDB. | O backend RedDB não deve anunciar exportação gerenciada até haver lease e commit de cursor/outbox atômico sob concorrência. O PostgreSQL ainda precisa de ensaio de restart e disputa entre réplicas. |
| Observabilidade | O mesmo teste HTTP de request logs passou em SQLite, PostgreSQL 17.9 e RedDB 1.48.3, incluindo fallback, filtros, resumo, streaming e reabertura do controle. Um teste adicional encontrou o ID de conta vazio na rota direta; a correção passou nos gateways de cotas PostgreSQL e RedDB. | Os relatórios desse contrato funcionam nos três bancos no cenário testado; ainda faltam disputa entre réplicas e carga. |
| MCP | Há servidores MCP de gestão e por chave, mas a criação da auditoria de ferramentas fica no bloco SQLite. | A ferramenta pode responder sem a trilha de auditoria esperada em backend remoto. |

## Direção de implementação

1. Manter um contrato observável por domínio: rota HTTP, escopo de tenant, ordenação, idempotência, segurança, restart e disputa entre réplicas. Rodar a mesma fixture em SQLite, PostgreSQL e RedDB antes de marcar a feature como pronta.
2. Tirar decisões de backend dos handlers. Cada domínio durável deve chamar uma operação de repositório com implementações por backend; erro explícito quando o contrato não estiver implementado. Evitar `sql_pool()` em novos handlers.
3. Priorizar o caminho quente e a operação: logs, cotas/uso, exportação, OAuth/rotação, catálogo/pricing, proxies e auditoria MCP. O [inventário TS→Rust](TS_RUST_HEADLESS_PARITY_2026-12-03.md) cobre os demais fluxos de tela e API.
4. Medir com a mesma carga e os mesmos dados. No RedDB, escolher tipos e índices nativos onde a consulta real os utiliza; o resumo remoto de logs do patch atual percorre páginas de 500 linhas e agrega em memória, portanto precisa de benchmark e, se o volume exigir, agregação/indexação no banco. Uma vantagem de storage ou latência ainda não foi demonstrada por essa implementação.
5. Partir os arquivos centrais por domínio depois de fixar os contratos e testes. Separar schema, consulta e handler de um domínio reduz o risco de uma mudança em PostgreSQL alterar um caminho SQLite ou RedDB sem revisão.

Critério de saída: a matriz de operações essenciais deve passar por API pura, testes de restart e concorrência nos três bancos, além do ensaio com contas e clientes reais descrito em [RUSTIFY_OPEN_WORK.md](RUSTIFY_OPEN_WORK.md). A comparação de performance SQLite/RedDB precisa medir throughput, latência p50/p95, CPU e bytes em disco sob a mesma carga, sem extrapolar a partir de um único teste funcional.
