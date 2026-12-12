# RedDB 1.48.10 e RedRouter — duas diferenças reproduzidas no RedWire

Validação local em 12 de dezembro de 2026. Instância descartável de RedDB 1.48.10 com TLS e autenticação. Consultas feitas pelo cliente Rust da aplicação. Os resultados abaixo também foram observados depois de reiniciar o servidor do teste. Os nomes de parâmetros substituem o identificador sintético usado no teste. Nenhuma chave de acesso é necessária para reproduzir os dados do exemplo.

## Comparação com o RedDB 1.54.0 em 12 de dezembro de 2026

Os dois problemas descritos abaixo reapareceram na 1.48.10 e não se repetiram no [servidor local 1.54.0](REMOTE_BACKEND_PARITY_AUDIT.md#reddb-1540-2026-12-12). Para isolar a versão do servidor, usei o mesmo executável de diagnóstico com cliente 1.48.10, TLS e autenticação nas duas instâncias descartáveis. Reabri o mesmo banco da 1.54.0 após encerrar o processo e repeti apenas os `SELECT`, sem recriar os dados.

Além da linha do exemplo abaixo, inseri uma chamada de outro token na mesma janela. A tabela de tarefas continha três linhas em `completed` e uma em `failed`.

| Consulta ou coluna esperada | 1.48.10 | 1.54.0 | 1.54.0 após reinício |
| --- | --- | --- | --- |
| `window_start >= 1797033600` | NULL | 4 | 4 |
| `window_start >= 1797050100` | NULL | 4 | 4 |
| `window_start >= 1797050101` | NULL | NULL | NULL |
| Comparação negada nos três limites | 4, 4, NULL | 4, 4, NULL | 4, 4, NULL |
| `COUNT(*) AS task_count` por estado | `COUNT(*)` | `task_count` | `task_count` |
| `SUM(request_count) AS qty` por token | `SUM(request_count)` | `qty` | `qty` |
| `AVG(request_count) AS mean` por token | `AVG(request_count)` | `mean` | `mean` |

Também copiei o diretório da instância 1.48.10 após o encerramento e abri a cópia com a 1.54.0. As oito consultas de leitura retornaram os mesmos resultados da última coluna sem reinserir os registros. O teste cobre as duas tabelas do exemplo em uma instância local. Uma atualização de produção ainda exige verificar o restante do schema e o procedimento de recuperação.

O teste Rust `remote_reddb_dashboard_sql_contract` verifica o predicado original e os três aliases diretamente pelo novo cliente, sem usar as adaptações do router. Ele cria uma tabela com nome aleatório e exige um servidor descartável. Em `rust/red-routerd`, defina `RED_ROUTER_TEST_DISPOSABLE=1` e `RED_ROUTER_TEST_REDDB_TLS_URL` com a URL autenticada `reds://` e o parâmetro `ca`. Execute `cargo test --locked -j 2 --test storage -- --ignored --exact remote_reddb_dashboard_sql_contract`.

## 1. Filtro composto perde a linha que deveria entrar na cota diária

O teste HTTP `remote_relay_tokens_call_chat_as_their_client_key` recebeu 200 em uma chamada que esperava 429 após atingir o limite de três chamadas. A gravação da quarta chamada deixou um total de quatro no mesmo intervalo de um minuto. Uma consulta direta pelo ID leu a linha. O filtro composto com `>=` descartou essa linha e o agregado retornou nulo. O router interpretava o resultado nulo como zero.

O trecho a seguir representa a estrutura da tabela e o conteúdo relevante da instância. A reprodução original usou o schema inicializado pelo próprio RedRouter e chamadas HTTP ao relay com provedor local simulado. O exemplo reduzido usa um ID fictício.

```sql
CREATE TABLE IF NOT EXISTS redrouter_relay_rate_limits (
  token_id TEXT NOT NULL,
  window_start BIGINT NOT NULL,
  request_count BIGINT NOT NULL DEFAULT = 0,
  cost REAL NOT NULL DEFAULT = 0
);
CREATE UNIQUE INDEX IF NOT EXISTS redrouter_relay_rate_unique
  ON redrouter_relay_rate_limits (token_id, window_start);
INSERT INTO redrouter_relay_rate_limits (token_id, window_start, request_count, cost)
  VALUES ('relay-example', 1797050100, 4, 0);
SELECT SUM(request_count) AS total_requests FROM redrouter_relay_rate_limits
  WHERE token_id = 'relay-example' AND window_start >= 1797033600;
SELECT SUM(request_count) AS total_requests FROM redrouter_relay_rate_limits
  WHERE token_id = 'relay-example' AND NOT (window_start < 1797033600);
```

Resultados do banco criado pelo router, com o mesmo ID em todas as consultas.

| Predicado junto ao ID | Esperado | Observado |
| --- | --- | --- |
| `window_start >= 1797033600` | 4 | NULL |
| `NOT (window_start < 1797033600)` | 4 | 4 |
| `NOT (window_start < 1797050100)` | 4 | 4 |
| `NOT (window_start < 1797050101)` | NULL | NULL |

O mesmo comportamento apareceu em `redrouter_relay_logs` com o par `token_id, rr_created_at`. A contagem foi 0 e depois 4 com os predicados equivalentes. O servidor recebeu os dois filtros em ambos os casos. A causa no mecanismo de execução ainda precisa ser isolada. Vale verificar o plano com e sem o índice composto.

A correção local usa a comparação negada para essas duas colunas não nulas apenas no dialeto RedDB. A soma e a contagem continuam no servidor. Os testes HTTP verificam a recusa, o cabeçalho de espera e a atividade persistida.

## 2. A coluna de uma agregação agrupada pode perder o alias

```sql
SELECT state, COUNT(*) AS task_count
FROM redrouter_a2a_tasks
GROUP BY state;
```

O cliente retornou os pares `state = completed, COUNT(*) = 3` e `state = failed, COUNT(*) = 1`. O campo `task_count` estava ausente. O mesmo ocorreu em consultas agrupadas com `SUM(tokens_saved)` e `AVG(savings_pct)`. Consultas escalares sem agrupamento preservaram os aliases no mesmo banco.

O router passou a aceitar a coluna pelo alias ou pela expressão observada. Os casos afetados incluem A2A, memória, analytics de compressão e contagens de regras de proteção. Para testar, usar banco descartável com registros e validar o nome e o tipo de cada coluna. Um conjunto vazio pode ocultar a divergência.

Os dois comportamentos são independentes do problema anterior de commits concorrentes. Não houve teste com provedores externos.
