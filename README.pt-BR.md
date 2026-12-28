# Potoca

**Teu código tá funcionando mesmo ou é só potoca?**

*([Read in English](README.md))*

O Potoca encontra bugs que os testes costumam deixar passar, em código Go e
Rust. Você escreve o que o código promete, como *nunca vendemos mais ingressos
do que temos*, e ele tenta todas as ordens de chamadas possíveis, dentro dos
limites que você define. Se alguma quebra a promessa, ele mostra exatamente
quais chamadas foram.

Esta é a saída real para uma loja de ingressos com um bug plantado (encurtada
com `…`):

```text
$ potoca verify --exec inventory-buggy
VIOLATED         inventory-buggy  .potoca/contracts/inventory-buggy.proof.yaml
  VIOLATED         NoOverselling  Sold <= Capacity
      counterexample on the model, confirmed on the implementation: 2 call(s), 20 step(s)
      initial: Available=3 Capacity=3 Refunded=0 Reserved=0 Sold=0
        1. Confirm(qty=2)   → nil   Available 3→1, Sold 0→2   buggy/inventory/inventory.go:53,55
        2. Confirm(qty=2)   → nil   Available 1→-1, Sold 2→4  buggy/inventory/inventory.go:53,55
      in the violating state: Sold = 4, Capacity = 3
      replay: CONFIRMED on the implementation — after 2 real call(s) NoOverselling is false on the implementation (Sold=4, Capacity=3)
  …
```

Duas confirmações de pagamento atrasadas venderam 4 ingressos de um evento que
tem 3. O Potoca achou essa sequência sozinho e depois a executou no código
compilado para confirmar.

## Para que serve

Para código que guarda estado e tem regras que precisam valer sempre:

- **Estoque e assentos:** nunca vender mais do que existe, nunca perder um item.
- **Pagamentos:** um webhook repetido, atrasado ou fora de ordem nunca cobra
  duas vezes.
- **Fluxos de status:** um pedido reembolsado nunca volta a ficar pago.
- **Dados compartilhados:** goroutines ou threads que usam o mesmo objeto nunca
  travam, disputam dados ou veem um total errado.
- **Limites e contadores:** a cota nunca estoura, o saldo nunca fica negativo.

Não serve para I/O, serviços inteiros ou interfaces: o Potoca verifica um tipo
e seus métodos por vez.

## O que resolve

Um teste confere as sequências em que alguém pensou. Os bugs caros estão nas
outras: o pagamento confirmado depois que a reserva expirou, o segundo webhook,
dois compradores no mesmo instante.

A verificação formal cobre esses casos, mas costuma exigir uma linguagem de
especificação e uma segunda versão do sistema mantida à mão. O Potoca monta o
modelo a partir do código que você já tem e o entrega ao
[TLC](https://github.com/tlaplus/tlaplus), o verificador oficial de TLA+.

- **O seu código não muda.** Sem anotações, macros, build tags ou dependências
  novas. As promessas ficam num YAML pequeno, fora do código. Para remover o
  Potoca, apague `potoca.toml` e `.potoca/`.
- **Ele diz o que não sabe.** Código que o Potoca não consegue modelar sai como
  `UNSUPPORTED` ou `INCONCLUSIVE`, nunca como aprovado.
- **Só executa o código do projeto se você pedir**, com `--exec` ou
  `potoca reproduce`.
- **Mesma entrada, mesmo veredito.** Nenhuma LLM participa e, depois de
  instalar o TLC, o próprio Potoca não usa a rede.

## Por que esse nome

*Potoca* é mentira, conversa fiada. Um código que diz "o estoque nunca fica
negativo" pode estar contando uma, e a ferramenta serve para descobrir.

## Estado

**V0.2, experimental.** O formato dos contratos e a saída ainda podem mudar.

| | |
|---|---|
| Go | [Um subconjunto da linguagem](docs/go-subset.md), com slices, maps, mutexes, atomics e chamadas entre funções |
| Rust | **Experimental**, com um [subconjunto bem menor](docs/rust-subset.md). `for` fora de intervalos, operações de bits, `Vec` e `String`, entre outros, são recusados com aviso. Precisa ser compilado do código-fonte |
| Sistemas | Linux e macOS, amd64 e arm64. Sem Windows. Veja a [compatibilidade](docs/compatibility.md) |

Leia [o que um veredito garante](docs/pt-BR/garantias.md) antes de confiar em um.

## Experimente

Você precisa do Go 1.27 ou mais novo e do Java 11 ou mais novo. Instale uma
[versão pronta](docs/install.md) ou compile com o Rust 1.100 ou mais novo:

```sh
git clone https://github.com/lucaswilliameufrasio/potoca && cd potoca
make install                     # potoca + potoca-go-frontend em ~/.cargo/bin
potoca tools install tlc         # baixa o TLC 1.8.0 e confere o SHA-256
cd examples/tickets
potoca verify --exec inventory-buggy
```

`examples/tickets/buggy/inventory/inventory.go` é Go comum. O contrato dele,
`.potoca/contracts/inventory-buggy.proof.yaml`, diz o que precisa valer
(encurtado):

```yaml
version: 1
target: { language: go, package: ./buggy/inventory, type: Inventory }
initial: { Capacity: 3, Available: 3 }
actions:
  - name: Confirm
    params: { qty: { range: [0, 2] } }
  # Reserve, Expire, Refund ...
invariants:
  - name: NoOverselling
    assert: Sold <= Capacity
  - name: StockConsistency
    assert: Available + Reserved + Sold + Refunded == Capacity
```

`potoca verify` sem nome roda os dez contratos do exemplo: reservas que
expiram, webhooks atrasados, repetidos e fora de ordem, compradores
simultâneos e reembolsos. As versões corretas passam e as defeituosas não.

**No seu projeto Go:** `potoca init` cria a configuração, `potoca discover`
lista os tipos que vale a pena verificar e `potoca suggest` escreve um primeiro
rascunho de contrato para você revisar.

**Para Rust**, compile o frontend extra, que precisa de um compilador nightly
fixado (o seu projeto continua no stable). Na raiz do repositório:

```sh
rustup toolchain install nightly-2026-12-02 --component rustc-dev,llvm-tools,rust-src,clippy,rustfmt
make install-rust-frontend
potoca -C examples/tickets-rust verify --exec inventory-buggy
```

## Comandos

| Comando | O que faz |
|---|---|
| `potoca init` | Cria `potoca.toml` e `.potoca/contracts/` |
| `potoca doctor` | Confere Go, Java, TLC, frontend e sandbox |
| `potoca tools install tlc` | Baixa o TLC 1.8.0 e verifica o digest |
| `potoca discover` | Lista os tipos Go que vale a pena verificar |
| `potoca suggest <tipo>` | Rascunha um contrato, para revisão, com invariantes conferidos pelo TLC |
| `potoca check` | Valida contratos contra o código, sem model checking |
| `potoca verify` | Extrai e verifica; com `--exec`, repete os contraexemplos no código real; `--format json\|sarif`, `--changed`, `--conformance` |
| `potoca model-check` | Igual ao `verify`, mas nunca executa o código do projeto |
| `potoca explain` | Mostra um resultado salvo por completo, com premissas |
| `potoca reproduce last` | Repete os contraexemplos no código real |
| `potoca report --format sarif` | Reemite resultados salvos |
| `potoca contracts diff --strict` | Falha (código 5) se um contrato foi enfraquecido |
| `potoca mutate <contrato>` | Teste de mutação: bugs injetados são pegos? |

Códigos de saída: `0` tudo vale, `1` violação, `2` sem veredito, `3` erro
de uso ou configuração, `4` erro de ferramenta, `5` contrato enfraquecido.

## Documentação

- [Guia em português](docs/pt-BR/guia.md) · [Garantias](docs/pt-BR/garantias.md)
- Em inglês: [contratos](docs/contracts.md), [subconjunto de Go](docs/go-subset.md),
  [subconjunto de Rust](docs/rust-subset.md), [instalação](docs/install.md),
  [garantias](docs/guarantees.md), [CLI](docs/cli.md),
  [arquitetura](ARCHITECTURE.md), [ADRs](docs/adr/), [roadmap](ROADMAP.md),
  [pesquisa](docs/research/)

## Licença

MIT ou Apache-2.0, à sua escolha. O TLC é um programa separado (MIT, do
projeto TLA+). O Potoca baixa uma cópia sem alterações das próprias
releases, com os [avisos](licenses/tlc-third-party.txt) das bibliotecas incluídas.
