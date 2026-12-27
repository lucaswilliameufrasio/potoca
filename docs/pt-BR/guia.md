# Guia do Potoca

Este guia leva você do zero até o primeiro contraexemplo no seu projeto Go.
A referência completa está em inglês: [contratos](../contracts.md),
[CLI](../cli.md) e [subconjunto de Go](../go-subset.md).

## 1. Instalação

```sh
git clone https://github.com/lucaswilliameufrasio/potoca
cd potoca && make install
potoca tools install tlc
```

`make install` coloca `potoca` e `potoca-go-frontend` em `~/.cargo/bin`.
`tools install` baixa o `tla2tools.jar` 1.8.0 de uma cópia, sem alterações, nas
releases do Potoca (o projeto TLA+ troca o arquivo da release 1.8.0) e confere o SHA-256 antes de aceitar o arquivo. É o único comando que usa a
rede.

## 2. Preparar o projeto

Na raiz do seu módulo Go:

```sh
potoca init
potoca doctor
```

O `init` cria `potoca.toml` e `.potoca/contracts/`. Nada no seu código muda.
Para desinstalar, basta apagar esses dois.

## 3. Escolher o que verificar

O Potoca verifica **um tipo struct e seus métodos**.
Bons candidatos são tipos com estado e regras: estoque, carrinho, máquina de
estados de pagamento, mapa de assentos, contadores com limite. O tipo precisa
usar o [subconjunto suportado](../go-subset.md) (inteiros, bool, string,
error, structs, arrays, `sync.Mutex`). Se usar algo fora dele, `potoca check` avisa onde.

## 4. Escrever o contrato

Crie `.potoca/contracts/estoque.proof.yaml`:

```yaml
version: 1
target:
  language: go
  package: ./internal/estoque
  type: Estoque
initial:
  Capacidade: 3
  Disponivel: 3
actions:
  - name: Reservar
    params: { qtd: { range: [0, 2] } }
  - name: Confirmar
    params: { qtd: { range: [0, 2] } }
invariants:
  - name: NuncaVendeDemais
    assert: Vendidos <= Capacidade
  - name: EstoqueFecha
    assert: Disponivel + Reservados + Vendidos == Capacidade
```

- `actions` são as chamadas que clientes podem fazer, com os valores
  possíveis de cada parâmetro. A verificação cobre **todas** as combinações,
  em qualquer ordem e em qualquer quantidade.
- `invariants` são expressões que precisam valer sempre que nenhuma chamada
  está em andamento.
- Para tempo, marque o parâmetro com `clock`: os valores nunca diminuem
  entre chamadas. Exemplo: `agora: { values: [0, 5, 9, 10, 15], clock: relogio }`
  para uma reserva que expira em 10 minutos.
- Para concorrência, use `model: { callers: 2 }`: duas goroutines chamando
  ao mesmo tempo, com todas as intercalações de leituras e escritas.

### Valores pequenos e abstratos

O TLC trabalha com inteiros de 32 bits (cerca de ±2,1 bilhões). Model checking
não precisa de grandezas reais, só das relações que importam. Use tempo em
minutos a partir de um início (0, 5, 9, 10, 15), dinheiro em poucas unidades
e IDs como 1, 2, 3. Um valor fora da faixa, no contrato ou numa constante do
código, dá `INCONCLUSIVE` antes de o TLC rodar, com a origem do número. Uma
conta que estoura a faixa durante a exploração também dá `INCONCLUSIVE`,
nunca aprovado.

## 5. Verificar

```sh
potoca check        # rápido: símbolos, tipos, construções suportadas
potoca verify       # model checking com TLC
```

Se algo quebrar, o Potoca mostra:

- a propriedade violada e a expressão;
- o estado inicial;
- cada chamada, com argumentos, retorno, linhas do código e campos alterados;
- os valores no estado que viola a propriedade;
- se o contraexemplo foi **confirmado no código real** (exige `--exec` ou
  `potoca reproduce`);
- o comando para reproduzir: `potoca reproduce <id>`.

## 6. Ler o resultado com cuidado

| Status | Leitura |
|---|---|
| `MODEL_CHECKED` | Todos os estados do modelo foram visitados, sem violação |
| `BOUNDED_VERIFIED` | Igual, mas só até N chamadas, ou só para intercalações sequencialmente consistentes se há condição de corrida ou se ela não foi verificada |
| `VIOLATED` | Existe contraexemplo |
| `INCONCLUSIVE` | Sem veredito: overflow fora da faixa do TLC, ação que nunca muda o estado etc. |
| `UNSUPPORTED` | O código usa algo que o Potoca ainda não modela |
| `TIMEOUT` | O TLC não terminou no tempo |

Uma mensagem "conditional" ao lado de um status aprovado indica uma
ressalva: a propriedade foi verificada só até o ponto em que outra quebrou,
ou o código tem condição de corrida. Veja [garantias](garantias.md).

## 7. No CI

```sh
potoca tools install tlc                    # guarde $POTOCA_HOME em cache
potoca contracts diff --base origin/main    # contrato enfraquecido? código 5
potoca verify --changed --format sarif > potoca.sarif
```

Sem `--exec`, o Potoca nunca executa o código analisado, diga o que disser o
`potoca.toml` (`execution.allow` é ignorado, com um aviso). Isso vale
também para repositórios de terceiros e pull requests de forks. Use `--exec` só
onde o código é confiável.

O `--changed` só reaproveita resultados que o Potoca gravou nesta máquina: ele
guarda um registro de cada um em `$POTOCA_HOME/receipts`. Para reaproveitar
entre execuções do CI, guarde em cache `paths.output` e `$POTOCA_HOME`, e
deixe `$POTOCA_HOME` fora do repositório.

## 8. A verificação está pegando bugs?

```sh
potoca mutate .potoca/contracts/estoque.proof.yaml
```

O Potoca injeta pequenos bugs (troca `<` por `<=`, apaga uma escrita,
desliga um `if`) e verifica de novo. Mutante que sobrevive indica
propriedade faltando, domínio estreito demais ou código redundante.
