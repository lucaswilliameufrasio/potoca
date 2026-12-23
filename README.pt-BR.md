# Potoca

**Teu código tá funcionando mesmo ou é só potoca?**

*(Your code makes promises. Potoca checks them. [Read in English](README.md))*

Potoca é uma ferramenta open source de verificação formal para código Go do
dia a dia. Você escreve, num contrato YAML pequeno e fora do código, o que o
seu código promete: *o estoque nunca fica negativo*, *um webhook duplicado
nunca cobra duas vezes*. O Potoca extrai um modelo do código Go sem alterá-lo
e usa o verificador oficial de TLA+, o TLC, para percorrer todos os estados
alcançáveis. Quando uma promessa quebra, ele mostra a sequência exata de
chamadas que leva ao erro e repete essa sequência no código real para
confirmar.

- **Zero mudança no seu código.** Sem anotações, macros, build tags,
  dependências de runtime ou edição de `go.mod`. Para remover, apague
  `potoca.toml` e `.potoca/`.
- **Determinístico.** O veredito vem do TLC, com semente e fingerprint
  fixos e versão fixada. Nenhuma LLM no caminho.
- **Offline.** Depois de `potoca tools install tlc`, nada acessa a rede. O
  TLC roda sem rede quando o sistema permite.
- **Resultado honesto.** `MODEL_CHECKED` quer dizer "explorado por completo
  dentro do modelo declarado". O que o Potoca não sabe modelar aparece como
  `UNSUPPORTED` ou `INCONCLUSIVE`, nunca como aprovado.

> Estado: **V0.1**, experimental. Só Go, e só um subconjunto da linguagem
> ([docs/go-subset.md](docs/go-subset.md)). Leia [o que um veredito
> garante](docs/pt-BR/garantias.md) antes de confiar em um.

## Demonstração em dois minutos

Requisitos: Go ≥ 1.27, Java ≥ 11, Rust ≥ 1.100 (para compilar o Potoca),
Linux ou macOS.

```sh
git clone https://github.com/lucaswilliameufrasio/potoca && cd potoca
make install                     # potoca + potoca-go-frontend em ~/.cargo/bin
potoca tools install tlc         # baixa o tla2tools.jar 1.8.0 e confere o SHA-256
cd examples/tickets
potoca doctor
potoca verify --exec inventory-buggy   # --exec: repete no código real
```

`examples/tickets/buggy/inventory/inventory.go` é Go comum, sem nenhuma
anotação, com dois bugs plantados. O contrato diz que nunca se vende mais
ingresso do que a capacidade e que o estoque sempre fecha:

```yaml
invariants:
  - name: NoOverselling
    assert: Sold <= Capacity
  - name: StockConsistency
    assert: Available + Reserved + Sold + Refunded == Capacity
```

O Potoca responde:

```text
VIOLATED         NoOverselling  Sold <= Capacity
    counterexample on the model, confirmed on the implementation: 2 call(s), 20 step(s)
    initial: Available=3 Capacity=3 Refunded=0 Reserved=0 Sold=0
      1. Confirm(qty=2)   → nil   Available 3→1, Sold 0→2   buggy/inventory/inventory.go:53,55
      2. Confirm(qty=2)   → nil   Available 1→-1, Sold 2→4  buggy/inventory/inventory.go:53,55
    replay: CONFIRMED on the implementation
VIOLATED         StockConsistency
      1. Confirm(qty=1)   → nil   Available 3→2, Sold 0→1
      2. Refund(qty=1)    → nil   Available 2→3, Refunded 0→1, Sold 1→0
```

Primeiro bug: uma confirmação de pagamento sem reserva tira ingresso direto
do disponível, então duas confirmações atrasadas vendem mais do que existe.
Segundo bug: o reembolso devolve o ingresso para venda. Os dois foram
achados só a partir do contrato e confirmados no Go compilado (via
`go test -overlay`, sem escrever nada no seu repositório).

`potoca verify` sem argumentos roda os dez contratos do estudo de caso de
venda de ingressos: reserva temporária com expiração em 10 minutos,
pagamento iniciado antes de expirar e confirmado depois, webhooks
duplicados e fora de ordem, compradores concorrentes, uso do ingresso e
reembolso sem devolver estoque. As variantes corretas saem `MODEL_CHECKED`,
as defeituosas e as com condição de corrida saem `VIOLATED`.

## Comandos

| Comando | O que faz |
|---|---|
| `potoca init` | Cria `potoca.toml` e `.potoca/contracts/` |
| `potoca doctor` | Confere Go, Java, TLC, frontend e sandbox |
| `potoca tools install tlc` | Baixa o TLC 1.8.0 e verifica o digest |
| `potoca check` | Valida contratos contra o código, sem model checking |
| `potoca verify` | Extrai, verifica e repete contraexemplos; `--format json\|sarif`, `--changed`, `--exec`, `--conformance` |
| `potoca model-check` | Igual ao `verify`, mas nunca executa o código do projeto |
| `potoca explain` | Mostra um resultado salvo por completo, com premissas |
| `potoca reproduce last` | Repete os contraexemplos no código real |
| `potoca report --format sarif` | Reemite resultados salvos |
| `potoca contracts diff --strict` | Falha (código 5) se um contrato foi enfraquecido |
| `potoca mutate` | Teste de mutação: bugs injetados são pegos? |

Códigos de saída: `0` tudo vale, `1` violação, `2` sem veredito, `3` erro
de uso ou configuração, `4` erro de ferramenta, `5` contrato enfraquecido.

## Documentação

- [Guia em português](docs/pt-BR/guia.md) · [Garantias](docs/pt-BR/garantias.md)
- Em inglês: [contratos](docs/contracts.md), [subconjunto de Go](docs/go-subset.md),
  [garantias](docs/guarantees.md), [CLI](docs/cli.md),
  [arquitetura](ARCHITECTURE.md), [ADRs](docs/adr/), [roadmap](ROADMAP.md),
  [pesquisa](docs/research/)

## Licença

MIT ou Apache-2.0, à sua escolha. O TLC é um programa separado (MIT, do
projeto TLA+). O Potoca o baixa da release oficial e não o redistribui.
