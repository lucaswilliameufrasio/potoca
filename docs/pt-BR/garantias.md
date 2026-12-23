# O que um veredito do Potoca garante

Resumo em português de [guarantees.md](../guarantees.md). Em caso de
divergência, vale o texto em inglês.

## A cadeia de raciocínio

Um veredito fala de três coisas, nesta ordem:

1. o **código Go** do pacote alvo, como o `go/packages` o tipa na sua máquina;
2. o **modelo extraído** (IR → TLA+), que é exato para o
   [subconjunto suportado](../go-subset.md). Tudo fora dele é reportado,
   nunca aproximado em silêncio;
3. o **contrato**: quais métodos, com quais argumentos, quantas goroutines,
   qual estado inicial e quais propriedades.

`MODEL_CHECKED` quer dizer que o TLC visitou **todos os estados alcançáveis**
desse modelo, sob essas premissas, sem achar violação. Não é prova sobre
argumentos fora dos domínios declarados, nem sobre mais goroutines do que o
declarado, nem sobre código que ficou fora do modelo.

## Modelo de execução

- Cada *caller* é uma goroutine que chama ações do contrato repetidamente.
- Dentro de uma chamada, cada leitura de campo, escrita de campo, `Lock` e
  `Unlock` é um passo atômico separado. Computação local é agrupada com o
  passo vizinho, o que é correto pela redução de Lipton. Dois acessos
  compartilhados nunca viram um passo só.
- `defer mu.Unlock()` roda na saída da função, inclusive em panic.
- Panic não recuperado para o programa inteiro e é reportado por `NoPanic`.
- Inteiros seguem Go: tipos de até 16 bits dão a volta exatamente. Tipos de
  32 e 64 bits são exatos enquanto cabem nos inteiros de 32 bits do TLC.
  Fora disso, o resultado é `INCONCLUSIVE`, nunca um veredito errado. A
  divisão trunca em direção a zero e a divisão por zero dá panic.

## Quando as propriedades são checadas

Invariantes do contrato são checados quando **nenhuma chamada está em
andamento** e nada deu panic, porque no meio de uma chamada o estado pode
estar legitimamente inconsistente. As propriedades embutidas (`NoPanic`,
`NoOverflow`, `NoDeadlock`, `NoLockLeak`, `NoDataRace`) valem em todo estado.

## Resultados condicionais

- **Depois de uma violação**, as demais propriedades são verificadas
  cortando os estados que já violam a primeira. A mensagem diz isso. Se o
  corte não deixar nada para explorar, elas ficam `INCONCLUSIVE`.
- **Depois de uma condição de corrida** (`NoDataRace` violado), um programa
  Go com data race não tem semântica sequencialmente consistente. As
  propriedades aprovadas passam a cobrir só intercalações sequencialmente
  consistentes e aparecem como `BOUNDED_VERIFIED`, nunca `MODEL_CHECKED`.
- **Sem a checagem de corrida** (`checks.no_data_race: false` com mais de um
  chamador), o Potoca não sabe se há corrida. As propriedades aprovadas também
  ficam `BOUNDED_VERIFIED`, e uma premissa diz que corridas não foram
  verificadas.

## Modelo × implementação

Todo contraexemplo nasce no modelo. Com execução permitida, o Potoca gera um
teste Go temporário via overlay (nada é escrito no seu repositório), faz as
mesmas chamadas no tipo real e compara os estados:

- **Confirmado**: o bug é real.
- **Divergiu**: o código real se comportou diferente do modelo. É bug do
  Potoca; por favor, reporte.
- **Não repetível**: depende de uma intercalação específica entre
  goroutines, ou de algo que um teste não observa (overflow, que o Go
  absorve em silêncio; estado do mutex).

## Vacuidade

Uma verificação que não checa nada parece igual a uma que passa. O Potoca
procura ações que nunca mudam o estado (`ActionEffective`, `INCONCLUSIVE`),
invariantes triviais (verdadeiros para qualquer valor) e, com `potoca
mutate`, código cujo comportamento nenhuma propriedade observa.

## O que o Potoca não afirma

- Nada sobre construções fora do subconjunto suportado.
- Nada sobre valores, estados iniciais ou número de goroutines fora do
  contrato.
- Nada sobre comportamentos de memória fraca de código com corrida, além de
  apontar a corrida.
- Nada sobre vivacidade ou término (o Potoca checa só segurança, além de
  deadlock).
- Os fingerprints de estado do TLC são hashes de 64 bits. O TLC estima a
  chance de colisão, e o Potoca guarda essa estimativa no resultado.
- Go, JVM e TLC são considerados confiáveis.

Cada resultado lista suas premissas: `potoca explain <id>`.
