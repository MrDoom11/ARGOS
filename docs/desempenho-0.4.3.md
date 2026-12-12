# ARGOS 0.4.3 · análise de desempenho

## Resultado a 200 ms

Em 30 segundos, a rede e cada disco passaram de 30 para 141–143 leituras válidas. Com as duas GPUs, o processo deixou de acumular os quatro handles por segundo observados na 0.4.2. Na 0.4.3, a média ficou em cerca de 4,7 leituras por segundo para esses sensores. O tempo entre leituras inclui o custo da consulta e o atraso do agendador do Windows.

| GPUs monitoradas | Versão | CPU total média | RAM residente (MiB) | Memória privada (MiB) | Leituras de rede e por disco | Variação de handles por rodada |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| RTX | 0.4.2 | 0,250% | 44,82 | 83,66 | 30 | +2 / +2 |
| RTX | 0.4.3 | 0,176% | 44,50 | 83,23 | 141–143 | +2 / +2 |
| RTX + Radeon | 0.4.2 | 0,252% | 45,48 | 84,61 | 30 | +120 / +120 |
| RTX + Radeon | 0.4.3 | 0,226% | 46,82 | 84,04 | 142 | 0 / 0 |

**Interpretação**

A média de CPU ficou abaixo de 0,3% em todos os cenários. O número de ciclos por rodada aumentou 2,6% com a RTX e 4,5% com as duas GPUs. Com as duas GPUs, a memória residente aumentou 1,34 MiB em média e a memória privada caiu 0,58 MiB. Duas rodadas curtas por cenário permitem identificar uma diferença grande de frequência ou crescimento contínuo de handles. Diferenças pequenas de CPU e RAM podem decorrer da variação entre as rodadas. A contagem de leituras indica quantas consultas forneceram valores válidos. Uma consulta pode retornar a mesma temperatura da anterior.

## Decisões de implementação

- **Leituras confiáveis.** Com o painel em 200 ms, a legenda expirava após 300 ms. Os eventos de apresentação do Windows podem chegar em lotes mais espaçados. A nova legenda usa a confirmação do coletor enquanto a captura indica atividade. Só os eventos entram nas curvas e estatísticas, com seus horários originais. Uma pausa real, falha ou encerramento do processo invalida o valor.
- **Frequência configurável.** Rede, discos, Radeon e ping usam o intervalo do painel. Cada destino de ping tem uma única sondagem em andamento. Ao receber o resultado, a rotina de ping avisa o coletor. O GPM da NVIDIA preserva o limite de 101 ms. O Windows e os drivers ainda podem atualizar os dados em outro ritmo.
- **Custo de coleta.** O ARGOS lê as métricas atuais da Radeon via ADLX e mantém um único histórico na aplicação. Na Radeon, os contadores de vídeo do Windows acompanham os gráficos ativos. Sem gráfico de vídeo, a descoberta dos motores continua em segundo plano a 1 Hz.
- **Memória e histórico.** As filas crescem conforme chegam leituras até o limite de cinco minutos. Cada amostra conserva o intervalo em vigor quando foi coletada. Os discos continuam sendo medidos com a janela minimizada, mas o ARGOS só copia as curvas ao receber um pedido de atualização do painel.
- **Rede e privacidade.** Os destinos de ping configurados podem receber até 5 sondagens por segundo em 200 ms e 10 em 100 ms, por destino. O teste de consumo manteve essas sondagens desativadas.

## Protocolo e resultados por rodada

Windows 11 build 26320, Ryzen 5 8600G com 12 processadores lógicos, GeForce RTX 5060 Ti e Radeon 760M. Compilações otimizadas para Windows x64. Em cada processo de teste, o painel de 6 × 3 foi desenhado em memória a 1920 × 277 pixels, com dois volumes e uma interface de rede. Foram 5 segundos de aquecimento e 30 segundos de medição, com 150 desenhos por rodada. As versões foram testadas separadamente, invertendo a ordem na segunda passagem.

O uso de CPU corresponde ao tempo de usuário e de kernel do processo dividido pela duração e pelos 12 processadores lógicos. Os ciclos foram medidos com `QueryProcessCycleTime`. A RAM residente e a memória privada são médias de 30 leituras, uma por segundo. A contagem de rede usa download. Para cada volume, foi usada a série ativa com maior número de amostras válidas. Para as GPUs, foi usada a temperatura.

| GPUs | Versão | Rodada | CPU | Milhões de ciclos | RAM (MiB) | Handles | Rede | Discos 1 / 2 | RTX / Radeon |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| RTX | 0.4.2 | 1 | 0,2083% | 3437,1 | 46,19 | 250 → 252 | 30 | 30 / 30 | 142 / — |
| RTX | 0.4.2 | 2 | 0,2908% | 3418,8 | 43,44 | 244 → 246 | 30 | 30 / 30 | 142 / — |
| RTX | 0.4.3 | 1 | 0,1953% | 3523,9 | 44,48 | 244 → 246 | 143 | 143 / 143 | 143 / — |
| RTX | 0.4.3 | 2 | 0,1562% | 3507,0 | 44,53 | 244 → 246 | 141 | 141 / 141 | 141 / — |
| RTX + Radeon | 0.4.2 | 1 | 0,2214% | 3602,3 | 45,52 | 273 → 393 | 30 | 30 / 30 | 142 / 29 |
| RTX + Radeon | 0.4.2 | 2 | 0,2821% | 3563,2 | 45,43 | 273 → 393 | 30 | 30 / 30 | 141 / 29 |
| RTX + Radeon | 0.4.3 | 1 | 0,2604% | 3740,6 | 47,24 | 256 → 256 | 142 | 142 / 142 | 142 / 141 |
| RTX + Radeon | 0.4.3 | 2 | 0,1910% | 3747,8 | 46,39 | 250 → 250 | 142 | 142 / 142 | 142 / 142 |

### Troca de intervalo durante a execução

Em um ensaio separado, o painel solicitou atualizações a cada 100 ms. Cada configuração durou aproximadamente 4,3 segundos. O primeiro ponto de CPU permaneceu no histórico durante todas as trocas.

| Intervalo solicitado | Uso de CPU | Rede | Discos 1 / 2 | RTX / Radeon | Consultas de vídeo da Radeon |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1.000 ms | 4 | 4 | 4 / 4 | 4 / 4 | 4 |
| 500 ms | 8 | 9 | 9 / 9 | 8 / 8 | 8 |
| 200 ms | 21 | 21 | 20 / 20 | 21 / 21 | 21 |
| 100 ms | 41 | 41 | 40 / 40 | 41 / 40 | 40 |
| 1.000 ms | 4 | 4 | 4 / 4 | 4 / 4 | 4 |

A coluna de vídeo conta ciclos de consulta, inclusive quando o Windows ainda não expõe um motor ativo. Os demais números representam amostras válidas.

## Limites da validação e prioridades

1. **Em jogo.** Os testes automatizados cobrem lotes atrasados, valores zero, interrupção de captura e mudança de intervalo. Falta reproduzir a cena DirectX com uma janela visível e comparar os percentis 95 e 99 do tempo de quadro com e sem o ARGOS. O ensaio em memória exclui a composição da janela e o custo da captura de um jogo.
2. **Serviço e ping.** O Windows negou acesso ao canal de teste do serviço de CPU tanto na 0.4.2 quanto na 0.4.3. Também bloqueou a abertura do ICMP local. A troca de intervalo do ping foi testada com um destino rejeitado localmente, sem medir RTT real. O consumo do serviço separado ficou fora das medições.
3. **Sessão prolongada.** Verificar o uso de memória e os handles por pelo menos 30 minutos com o histórico cheio, alternando a janela aberta e minimizada. Repetir com uma carga de vídeo ativa antes de aumentar o custo de consulta dos contadores do Windows. Os resultados atuais não estimam potência em watts nem perda de FPS.
