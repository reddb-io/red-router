# RedDB 1.46.4 aceita dois commits concorrentes na mesma linha

## Reteste com RedDB 1.48.1 (3 de dezembro de 2026)

A [versão 1.48.1](https://github.com/reddb-io/reddb/releases/tag/v1.48.1) inclui a [correção #3133](https://github.com/reddb-io/reddb/pull/3133) para commits simultâneos sobre a mesma linha. Retestamos o binário Windows publicado (`reddb 1.48.1`, SHA-256 `CE4E5701ABA43177EEABAF657793E973DE5957AF6718CD51E91233DE566C35B6`) com `@reddb-io/client-bun@1.48.1`, três conexões RedWire independentes e um arquivo persistente descartável. O checksum do binário coincidiu com o arquivo `.sha256` da release.

Repetimos 12 chaves em cada combinação de `BEGIN` ou `BEGIN ISOLATION LEVEL SERIALIZABLE` e quatro sequências de atualização e commit: 96 casos. Nos **24 casos com commits simultâneos**, exatamente um commit confirmou e o outro recebeu `serialization conflict`. A busca por chave, `COUNT(*) WHERE id` e a varredura completa concordaram: uma linha por chave, `revision = 1`. Após checkpoint HTTP 200, encerramento e reabertura do mesmo `.rdb`, **zero das 96 chaves** tinha linha duplicada. Os 24 casos em sequência confirmaram ambos os commits e terminaram com `revision = 2`; os demais 48 controles rejeitaram o escritor com snapshot antigo. O caso individual registrou `COMMIT — xid=665 committed` contra `serialization conflict: table row tx_counter/1137 was modified by concurrent transaction 665`.

Os [96 resultados completos](REDDB_1481_RETEST_CASES.json) e a [varredura após restart](REDDB_1481_RETEST_RESTART.json) preservam as respostas recebidas. O defeito de confirmação dupla foi corrigido para essa matriz local. A própria descrição da #3133 ressalva que a atualização não reconcilia linhas já duplicadas por versões anteriores nem desfaz confirmações que a aplicação já aceitou. Bancos existentes precisam de auditoria antes da migração. Este reteste não mede capacidade de produção ou substitui a validação fim a fim do RedRouter.

## Resumo para triagem

Dois clientes RedWire iniciaram transações a partir da mesma versão de uma linha, leram `revision = 0` e executaram `UPDATE ... SET revision = revision + 1` na linha de mesma chave primária. Quando os dois comandos `COMMIT` foram enviados em paralelo, ambos receberam confirmação de sucesso. Uma terceira conexão leu `revision = 1` por chave primária e encontrou duas entradas com o mesmo `id` e `rid` em `SELECT *`. O resultado persistiu depois de checkpoint, encerramento do servidor e reabertura do mesmo arquivo.

O cenário ocorreu em **12 de 12 tentativas** com `BEGIN` e **12 de 12** com `BEGIN ISOLATION LEVEL SERIALIZABLE`. O retorno de `BEGIN ISOLATION LEVEL SERIALIZABLE` ainda descreveu o isolamento como `snapshot isolation`. A reprodução afeta a garantia de conflito de escrita e a consistência de enumeração de linhas.

## Ambiente e versão

- Servidor `reddb 1.46.4`, binário `red-1.46.4.exe`, SHA-256 `4FFD31085E97768A6C95179BF17EE153719EF2E5D3B844D3FD61471B53602FB0`.
- Cliente `@reddb-io/client-bun@1.46.4` em Bun 1.4.5.
- Windows 11 Home Single Language, versão 10.0.22621.
- Servidor local iniciado com `red server --path <arquivo>.rdb --wire-bind 127.0.0.1:<porta> --http-bind 127.0.0.1:<porta> --grpc-bind 127.0.0.1:<porta> --no-auth --no-log-file`.
- Três conexões independentes no mesmo processo. Uma para cada transação e outra para conferir o resultado. Cada caso usou uma chave `id` exclusiva.

## Passos mínimos

```sql
CREATE TABLE tx_counter (
  id TEXT PRIMARY KEY,
  revision INTEGER NOT NULL
);
INSERT INTO tx_counter (id, revision) VALUES ('exemplo', 0);
```

1. Abrir as conexões A, B e C para o mesmo servidor. A e B enviam `BEGIN`.
2. A e B leem `SELECT id, revision, rid FROM tx_counter WHERE id = 'exemplo'`. As duas recebem `revision = 0`.
3. A e B executam `UPDATE tx_counter SET revision = revision + 1 WHERE id = 'exemplo'`. Cada resposta informa uma linha afetada.
4. Enviar `COMMIT` nas duas conexões com `Promise.all`, de modo que os commits se sobreponham.
5. Pela conexão C, consultar `SELECT id, revision, rid FROM tx_counter WHERE id = 'exemplo'`, `SELECT COUNT(*) ... WHERE id = 'exemplo'` e `SELECT id, revision, rid FROM tx_counter`.

O [script de reprodução](../../scripts/repro-reddb-concurrent-commit.ts) executa esses passos e grava o JSON retornado pelo servidor. Execute-o em uma pasta descartável que contenha `@reddb-io/client-bun@1.46.4`. Informe `REDDB_WIRE` e `REDDB_EVIDENCE` no ambiente, execute `bun repro-reddb-concurrent-commit.ts write`, faça checkpoint e reinicie o servidor com o mesmo `--path`, e execute `bun repro-reddb-concurrent-commit.ts verify`.

## Resultado observado

No primeiro caso concorrente da bateria, A iniciou com xid 665 e B com xid 666. Cada conexão leu `revision = 0` e recebeu `affected = 1` no `UPDATE`. A respondeu `COMMIT — xid=665 committed`. B respondeu `COMMIT — xid=666 committed`. A consulta por `id` na conexão C retornou uma linha com `revision = 1` e `rid = 1137`. `COUNT(*) WHERE id = ...` retornou 1. A leitura completa retornou **duas entradas** com `id`, `revision = 1` e `rid = 1137` idênticos.

Se as duas alterações fossem confirmadas, `revision` deveria refletir duas incrementações. Se o isolamento rejeitasse uma delas, uma chamada `COMMIT` deveria indicar conflito. As duas confirmações simultâneas, o valor final 1 e as duas entradas na varredura são incompatíveis entre si.

## Controles executados

| Execução, 12 tentativas por cenário | Respostas de commit | Leitura por chave | Entradas na varredura |
| --- | --- | --- | --- |
| Transações em sequência | Ambas confirmadas | `revision = 2` | Uma |
| B executa o `UPDATE` depois do commit de A, mantendo o snapshot antigo | A confirma, B recebe `serialization conflict` | `revision = 1` | Uma |
| A e B executam `UPDATE` antes dos commits, que chegam em sequência | A confirma, B recebe `serialization conflict` | `revision = 1` | Uma |
| A e B executam `UPDATE` e enviam os commits simultaneamente | Ambas confirmadas | `revision = 1` | Duas com o mesmo `rid` |

Os mesmos quatro resultados ocorreram com `BEGIN ISOLATION LEVEL SERIALIZABLE`. O erro recebido no controle sequencial foi `query error: serialization conflict: table row tx_counter/<rid> was modified by concurrent transaction <xid>`.

## Verificação após restart

Após as 96 tentativas, o endpoint `POST /v1/ops/physical/checkpoint` respondeu HTTP 200. O servidor foi encerrado e iniciado novamente com o **mesmo arquivo `.rdb`**. Uma nova conexão leu novamente todas as chaves. Em cada um dos 24 casos de commits simultâneos, a varredura ainda trouxe duas entradas com o mesmo `id`, o mesmo `rid` e `revision = 1`. Os outros 72 casos preservaram uma entrada por chave com o resultado esperado. O [JSON resumido](REDDB_CONCURRENT_COMMIT_EVIDENCE.json) contém a contagem de cada cenário e exemplos das respostas. Os [96 casos completos](REDDB_CONCURRENT_COMMIT_RAW_CASES.json) e a [varredura completa após o restart](REDDB_CONCURRENT_COMMIT_RAW_RESTART.json) preservam os resultados brutos.

## Impacto para o RedRouter

Uma reserva de cota consulta o saldo antes de criar uma retenção. Se duas réplicas fazem a decisão no mesmo snapshot e recebem confirmação de commit, ambas podem admitir o último saldo. O teste acima demonstra a falha da operação de incremento em uma linha. Ele ainda não mede a frequência do problema sob tráfego real do RedRouter. A varredura duplicada também pode inflar relatórios que somam linhas.

Foi testado separadamente `pg_try_advisory_lock` em conexões RedWire e o lock serializou 30 de 30 disputas simultâneas numa fixture de reservas. O RedRouter está sendo adaptado para adquirir esse lock antes de iniciar a transação e soltá-lo após o commit. Essa medida depende de todas as réplicas usarem o mesmo servidor e merece validação de recuperação quando uma conexão cai abruptamente.

## Pistas para investigação no RedDB

A diferença entre os commits enviados em sequência e em paralelo sugere uma janela de corrida na verificação de conflitos ou na publicação do estado do commit. O fato de `SELECT *` mostrar duas entradas com o mesmo `rid`, enquanto a busca por chave e `COUNT(*) WHERE id` mostram uma, indica uma segunda consequência na materialização ou enumeração das versões. Essas são hipóteses para orientar a investigação. A reprodução estabelece os resultados observados sem identificar ainda uma linha de código como causa.
