<p align="center">
  <img src="docs/assets/argos.png" alt="Emblema do ARGOS" width="112" height="112">
</p>

<h1 align="center">ARGOS</h1>

<p align="center"><strong>Monitor de hardware em tempo real para Windows</strong></p>

<p align="center">
  Monitore CPU, GPU, memória, FPS, rede, armazenamento e bateria. Registre sessões e compare leituras no próprio ARGOS.
</p>

<p align="center">
  <a href="https://github.com/MrDoom11/ARGOS/releases/latest/download/ARGOS-Setup.exe"><strong>Baixar ARGOS para Windows x64</strong></a>
  · <a href="https://github.com/MrDoom11/ARGOS/releases">Notas das versões</a>
</p>

<p align="center">
  <a href="#instalação">Instalação</a> · <a href="#guia-do-painel">Configurações</a> · <a href="#logs-e-análise-de-telemetria">Logs</a> · <a href="#analisador-de-telemetria">Analisador</a> · <a href="#comparar-mostradores">Comparar gráficos</a> · <a href="#métricas-e-permissões">Métricas</a> · <a href="#compilar-do-código-fonte">Compilação</a> · <a href="#diagnóstico-no-console">Diagnóstico</a> · <a href="ROADMAP.md">Roadmap</a>
</p>

![Painel do ARGOS em tema escuro com gráficos de temperatura, potência, atividade da GPU, VRAM, CPU e RAM](docs/screenshots/painel.jpg)

**Novidades da versão 0.6.0** · [Veja o que mudou desde a 0.5.3 e confira as limitações de hardware e software](release-notes/0.6.0.md)

## O que o ARGOS monitora

O ARGOS é um aplicativo nativo escrito em Rust. Ele obtém as leituras diretamente das APIs do Windows e dos drivers de vídeo e mantém o histórico em memória no próprio computador.

<details>
<summary>Ver todos os grupos de sensores e as leituras disponíveis</summary>

| Grupo | Leituras disponíveis |
| --- | --- |
| **Processador** | Uso total, processador lógico mais ocupado, temperatura, potência média do pacote e limitação térmica informada pelo Windows. |
| **Memória** | RAM usada e disponível. |
| **Apps** | Até três aplicativos por recurso, com rankings independentes de RAM, VRAM, CPU, GPU, disco e rede. |
| **Sistema** | Eventos de hardware do WHEA-Logger registrados desde a ativação do contador. |
| **Placa de vídeo** | Uso, temperatura, potência da placa, clocks, VRAM e atividade dos motores de vídeo conforme o modelo e o driver. Nas NVIDIA compatíveis, também há limites de potência e temperatura e tráfego PCIe RX e TX. É possível acompanhar placas NVIDIA, AMD Radeon e Intel ao mesmo tempo. |
| **Bateria e carregador** | Nível, tensão, corrente calculada, potência, energia, capacidade, saúde, ciclos, carga e alimentação externa. Leituras do carregador dependem de telemetria própria. |
| **Contadores NVIDIA GPM** | Atividade dos SMs, ocupação de warps, atividade Tensor e FP32 e uso da largura de banda da VRAM nas GPUs que expõem esses contadores. |
| **Quadros** | FPS do aplicativo, 1% Low, GPU Busy, pico do intervalo entre quadros e pico do tempo dentro de `Present()`. |
| **Rede** | Download e upload do adaptador físico escolhido, latência do aplicativo, ping personalizado para até quatro destinos, jitter e perda de respostas ICMP. |
| **Armazenamento** | Taxas e latências médias de leitura e escrita, atividade de E/S e espaço ocupado por volume local. |

</details>

## Instalação

| Sistema | Compatibilidade |
| --- | --- |
| **Windows 11 x64** | Sistema recomendado e alvo das otimizações do ARGOS. |
| **Windows 10 22H2 x64** | O instalador aceita a build 19045 a partir do ARGOS 0.4.1. O aplicativo pode apresentar problemas de funcionamento nesse sistema. |

O suporte regular da Microsoft ao Windows 10 22H2 terminou em **14 de outubro de 2025**. [Ciclo de vida do Windows 10](https://learn.microsoft.com/pt-br/lifecycle/announcements/windows-10-end-of-support)

Baixe e abra `ARGOS-Setup.exe`. A tela inicial oferece duas opções. [Última versão estável](https://github.com/MrDoom11/ARGOS/releases/latest)

| Opção | Como funciona |
| --- | --- |
| **Somente executar** | Abre o painel a partir de uma pasta temporária e limpa os arquivos extraídos ao fechar. Pode aproveitar o serviço de sensores da CPU se ele já estiver instalado. |
| **Instalar** | Instala o ARGOS para a conta atual e cria um atalho no menu Iniciar. Em processadores compatíveis, o instalador solicita permissão de administrador para preparar o componente de temperatura e potência da CPU. |

<details>
<summary>Ver a tela inicial do instalador</summary>

![Instalador do ARGOS com as opções Somente executar, Instalar e Cancelar](docs/screenshots/instalador.jpg)

</details>

Para abrir o painel ao entrar na conta do Windows, use **Preferências → Iniciar com o Windows** na versão instalada. Para desinstalar o ARGOS, procure por ele na lista de aplicativos instalados do Windows.

### Atualizações

Na versão instalada e no modo **Somente executar** do pacote oficial, o ARGOS procura novas versões estáveis ao abrir e a cada hora, mesmo minimizado. Quando uma atualização está pronta, o painel exibe um aviso e o menu marca **Preferências** com **Nova versão**. Se o painel estiver oculto, o ARGOS também envia uma notificação silenciosa pela bandeja do Windows.

Para verificar agora, clique com o botão direito no painel e abra **Preferências → Atualizações → Buscar por atualizações**. O resultado aparece na mesma aba. Se houver uma versão disponível, escolha **Atualizar e reiniciar** ou **Atualizar ao fechar**. O agendamento vale para a sessão atual. As novidades aparecem na primeira abertura após a atualização.

Se o painel estiver aberto como administrador da mesma conta do Windows, mantenha **Sempre abrir como administrador** como preferir. O painel aguarda o atualizador confirmar a abertura com permissões normais antes de fechar para reiniciar. Ao reabrir, o ARGOS volta a seguir a preferência de elevação.

<details>
<summary>Verificação de atualizações e escolha da versão</summary>

O atualizador confere a assinatura Ed25519 do manifesto e o SHA-256 do instalador baixado.

O painel mantém uma janela por conta do Windows. Uma versão igual ou mais antiga traz o painel aberto para frente. Uma versão mais nova oferece a troca após fechá-lo. O instalador pede para fechar o painel antes de substituir a versão instalada e bloqueia a instalação sobre uma versão mais nova.

Com o painel fechado, **Somente executar** pode oferecer a escolha entre a versão instalada e a versão do pacote. Os dois modos compartilham as preferências da conta. Atualizações verificadas no modo **Somente executar** ficam no perfil do Windows e podem ser reaproveitadas pelo lançador.

</details>

## Guia do painel

Na primeira abertura, o guia rápido apresenta os controles. Se houver um segundo monitor, o ARGOS abre nele por padrão. A grade inicial mostra **uso da CPU**, **temperatura da CPU**, **RAM usada** e **FPS**. Abra o menu com o **botão direito** para ajustar a exibição.

Para montar um painel de jogos, abra **Grade → Presets → Jogos** ou escolha as leituras em **Sensores**. Use **Ctrl+K** para localizar um ajuste pelo nome. Clique nas imagens para ampliá-las.

| **Sensores · F2** | **Grade · F4** |
| :---: | :---: |
| [![Menu Sensores com oito leituras ativas, de uso da CPU a upload, e um lápis ao lado de cada nome](docs/screenshots/menu-sensores.png)](docs/screenshots/menu-sensores.png) | [![Menu Grade com quatro colunas e duas linhas selecionadas na matriz de 10 × 10](docs/screenshots/menu-grade.png)](docs/screenshots/menu-grade.png) |
| Marque as leituras por categoria. Em **Ativos**, use o lápis para renomeá-las. | Clique no canto inferior direito da área desejada. A grade 4 × 2 do exemplo tem oito posições. |

| **Aparência** | **Preferências** |
| :---: | :---: |
| [![Menu Aparência no tema claro com opacidade do fundo em 100% e ajuste de cores por sensor](docs/screenshots/menu-aparencia.png)](docs/screenshots/menu-aparencia.png) | [![Menu Preferências no modo Somente executar com opções de administrador, atualizações, ajuda e recuperação](docs/screenshots/menu-preferencias.png)](docs/screenshots/menu-preferencias.png) |
| Escolha o tema, a opacidade do fundo e as cores de cada sensor. | Gerencie as atualizações e a inicialização. Iniciar com o Windows exige a instalação. |

**Coleta** define o intervalo entre leituras. A cada 200 ms, o painel solicita cinco leituras por segundo. **Histórico** (`F3`) define o período que o painel mantém em memória. Para guardar uma sessão mais longa, use [Logs](#logs-e-análise-de-telemetria).

<details>
<summary>Ver atalhos, formatos de exibição e controles da janela</summary>

| Para fazer isto | Use |
| --- | --- |
| Localizar um sensor ou ajuste | Use **Ctrl+K** no menu rápido. A busca reconhece o nome original e o nome personalizado. Arraste o menu pelo cabeçalho para ver a grade enquanto edita. |
| Escolher sensores e renomeá-los | Abra **Sensores** (`F2`) e selecione uma categoria. Em **Ativos**, as leituras aparecem agrupadas por célula. Clique no lápis para editar o nome. |
| Ajustar a grade | Use **Grade** (`F4`) e clique no canto inferior direito da área desejada. O limite é de 10 × 10, até 100 posições. |
| Aplicar um preset | Abra **Grade → Presets**, escolha um perfil e confira os sensores antes de confirmar. Use **Ctrl+Z** para voltar à grade anterior na mesma sessão. |
| Escolher um mostrador | Clique em uma célula para mudar o formato. Use gráfico, valor, barra, ranking ou lista, conforme a leitura. Mescle curvas da mesma unidade ou agrupe até três leituras em uma lista. |
| Reorganizar o painel | Ative **Editar grade** para arrastar as células mesmo com opacidade de 0%. Clique em **Concluir** para voltar ao comportamento anterior. Escolher um sensor ativo em uma célula vazia move o mostrador inteiro. |
| Desfazer ou refazer | Com o painel em foco, use **Ctrl+Z** ou **Ctrl+Y**. O histórico guarda até 32 alterações na sessão. O ARGOS salva a configuração ao fechar e descarta o histórico de edição. |
| Mover ou redimensionar a janela | Abra **Janela → Mover janela** e arraste o painel. Arraste as bordas para redimensionar. No modo normal, é possível encaixar a janela com o FancyZones do PowerToys. |
| Manter o painel visível | Ative **Janela → Sempre no topo** para manter o ARGOS acima das janelas comuns. A opção fica salva e volta a valer ao sair do modo dropdown. |
| Ajustar tema, opacidade e cores | Abra **Aparência**. Com opacidade abaixo de 100%, use a faixa superior de 10 pixels para acessar o menu. Fora do modo de edição, a barra de rolagem continua interativa e os demais cliques passam para o aplicativo de baixo. |
| Definir o histórico | Em **Histórico** (`F3`), escolha 30 s, 1 min, 2 min ou 5 min. O painel mantém na RAM apenas as amostras desse período. Reduzir o período descarta as leituras mais antigas. Ao ampliá-lo, o gráfico se completa com as próximas coletas. |
| Alterar a cadência de leitura | Em **Coleta**, escolha 100, 200, 500 ou 1.000 ms. A coleta desconta o tempo da consulta quando ela cabe no intervalo. Após uma pausa, os sensores retomam sem repetir leituras para preencher a lacuna. O GPM da NVIDIA exige no mínimo 101 ms. |

</details>

A coleta continua enquanto a janela estiver minimizada. Para mostrar o painel outra vez, clique no ícone do ARGOS perto do relógio. As preferências de gráficos, aparência e posição da janela ficam em `%LOCALAPPDATA%\ARGOS\dashboard-multi.cfg`. Layouts da versão 0.2.x podem ser reaproveitados na primeira abertura.

### Presets

Cada preset substitui todas as páginas da grade por uma página editável. A prévia indica as dimensões antes de confirmar. O ARGOS preserva os nomes personalizados, as cores, o intervalo de coleta, o histórico selecionado e as preferências da janela.

<details>
<summary>Ver os sete presets e os sensores de cada perfil</summary>

Os presets usam gráficos para todas as leituras compatíveis, incluindo FPS e 1% Low. O consumo por aplicativo mantém o ranking, o limite térmico da CPU mostra o estado e os erros WHEA usam um contador.

| Preset | Leituras |
| --- | --- |
| Visão geral | Uso de CPU e GPU, RAM, VRAM, download e upload. |
| Jogos | FPS, 1% Low, intervalo entre quadros, GPU Busy, CPU, GPU, RAM e VRAM. |
| Streaming | Upload, CPU, GPU, FPS, RAM e codificação de vídeo. |
| Temperatura e energia | Temperatura e potência da CPU e da GPU, limite térmico da CPU e erros WHEA. |
| Rede | Download, upload, consumo por aplicativo, ping, jitter e perda no jogo. |
| Consumo por app | Rankings separados de CPU, GPU, RAM, VRAM, disco e rede. |
| Escolha do desenvolvedor | Grade 6 × 4 com até 40 sensores. Mescla as curvas de CPU e GPU, memória, vídeo, PCIe, discos e rede. Inclui FPS, latências, erros WHEA, limites de hardware e consumo dos apps. |

Os presets usam a primeira GPU monitorada. Em **Streaming**, o ARGOS usa o motor de vídeo combinado quando a Radeon só expõe esse contador e mostra a VRAM quando não há contador de codificação ou de vídeo disponível. O aplicativo monitorado e a interface de rede continuam os mesmos.

**Escolha do desenvolvedor** preserva a posição das 24 células. Compara até dois volumes, dando preferência às unidades C: e Y:, e mantém os destinos de ping configurados. Quando faltar algum dispositivo, a célula mostra as demais curvas do grupo ou fica vazia. Na última linha, duas listas agrupam os limites de CPU e GPU e os apps com maior uso de CPU e RAM.

</details>

### Modo dropdown

Em **Janela**, escolha o monitor e ative o modo dropdown. O painel fica recolhido no topo e abre quando o cursor permanece na faixa de ativação. Ajuste **Largura da faixa** de 5% a 100% do monitor e **Tempo para abrir** de imediato a 1 s, em passos de 50 ms. O padrão de abertura é 150 ms. Você também pode configurar um atalho global. **Fixar aberto** mantém o painel visível. Os gráficos e a coleta continuam ativos enquanto ele estiver recolhido.

## Logs e análise de telemetria

O ARGOS inicia com o log desligado. Para investigar uma queda de FPS, registre alguns segundos antes e depois do problema. As capturas a seguir mostram o **ARGOS 0.6.0 com dados simulados**.

1. Abra **Sensores** (`F2`) e ative as leituras que quer comparar, como uso da CPU, atividade da GPU e FPS do aplicativo. Em **Sensores → FPS → Aplicativo monitorado**, escolha o jogo ou acompanhe o aplicativo em foco.
2. Antes de iniciar, abra **Logs → Configurações de log**. Escolha a pasta, os dados e o intervalo do painel. Defina a duração em minutos ou use `0` para encerrar manualmente. Alguns sensores têm intervalo próprio.
3. Use **Logs → Iniciar log** e depois **Encerrar log**. Para controlar a sessão durante um jogo, configure **Logs → Definir atalho global**. O atalho funciona mesmo com o painel oculto.
4. Abra **Logs → Analisar logs** para [examinar a sessão](#analisador-de-telemetria). Para localizar os arquivos, use **Logs → Abrir pasta de logs**.

| **Logs** | **Configurações de log** |
| :---: | :---: |
| [![Menu Logs com ações para iniciar, analisar e configurar uma sessão e com os eventos recentes dos processos](docs/screenshots/menu-logs.png)](docs/screenshots/menu-logs.png) | [![Configurações de log com pasta padrão, sensores e processos, intervalo de 200 ms e duração de 15 minutos](docs/screenshots/configuracoes-log.png)](docs/screenshots/configuracoes-log.png) |
| Consulte as últimas aberturas e saídas de processos na linha do tempo. | Neste exemplo, o ARGOS registra sensores e processos por 15 minutos. |

O painel mostra um aviso curto ao iniciar e outro após salvar os arquivos, inclusive no encerramento automático. Se estiver oculto, exibe apenas o aviso mais recente ao reaparecer. Uma marca no canto do painel e a dica do ícone na bandeja indicam que o log está ativo. Em caso de falha, consulte **Logs → Ver erro do log**.

| Dados incluídos | O que o ARGOS salva |
| --- | --- |
| Sensores e processos (padrão) | Sensores, consumo por PID, rankings, eventos, processo pai, criação em UTC e serviços associados quando o Windows permite. |
| Apenas sensores | Leituras do painel e inventário, sem histórico dos processos. |
| Sensores e processos + detalhes | Acrescenta o caminho do executável e nomes de opções reconhecidas aos eventos. Os valores dos argumentos e a linha de comando completa ficam de fora. |

Cada sessão fica em uma pasta com data e hora em `%LOCALAPPDATA%\ARGOS\Logs` por padrão. As versões de teste usam `%LOCALAPPDATA%\ARGOS\Preview\Logs`. **Abrir pasta de logs** leva à última sessão desta execução ou à pasta de sessões. Os arquivos permanecem no computador até que você os remova.

<details>
<summary>O que fica salvo e como os arquivos são escritos durante a coleta</summary>

O ARGOS cria dois arquivos ao iniciar a sessão. As exportações `serie.csv` e `analise-ia.txt` são opcionais e podem ser geradas depois, no analisador.

| Arquivo | Conteúdo |
| --- | --- |
| `log.txt` | Sessão completa com guia de leitura, amostras, eventos, rankings e consumo por PID. Ao encerrar, recebe as estatísticas e o total de lotes perdidos. |
| `timeline.txt` | Quando a coleta inclui processos, registra os programas presentes na primeira leitura, aberturas, saídas e mudanças de serviços, com os dados de cada processo. |

O inventário no início do log identifica a versão e a compilação do Windows, o tempo ligado, a execução com privilégios elevados, CPU, memória utilizável, GPUs e drivers, discos locais e plano de energia. O log informa há quanto tempo o painel coleta dados e o estado inicial das sessões de FPS e descoberta de ping. Quando você inclui processos, registra também se a captura de disco e rede já estava ativa ou aguardava uma nova tentativa. Os dados disponíveis dependem das permissões e do hardware.

Uma tarefa em segundo plano acrescenta linhas em UTF-8 com colunas separadas por tabulações. Ela descarrega os buffers a cada segundo e ao encerrar a sessão. Fechar o programa também drena a fila. Uma interrupção abrupta pode deixar o arquivo parcial. Sem a linha `# Fim`, a sessão pode estar em andamento ou incompleta.

</details>

### Analisador de Telemetria

Em **Logs → Analisar logs**, o ARGOS abre uma janela no mesmo tema do menu e mantém o painel coletando. Use **Abrir log** para escolher o `log.txt` de outra sessão. Durante uma coleta, clique em **Atualizar** para ler as novas linhas completas.

[![Analisador no tema escuro com CPU, GPU e FPS sobrepostos, eventos de processos à esquerda e maiores consumidores abaixo do gráfico](docs/screenshots/analisador.png)](docs/screenshots/analisador.png)

**Como investigar a queda de FPS do exemplo**

1. Clique na curva verde às **20:15:31**. O jogo registra **47,77 FPS** no eixo direito. No eixo esquerdo, o uso da CPU chega a **87,92%** e a atividade da GPU cai para **37,53%**.
2. Confira a **Linha do tempo**. O processo `Captura.exe` abriu às **20:15:21**, dez segundos antes do ponto selecionado.
3. Em **Maiores consumidores até o cursor**, `Jogo.exe` usa **38,68%** da CPU e `Captura.exe` usa **36,05%**. Compare o trecho anterior à abertura com o período após o fechamento às **20:15:44.400**. A coincidência indica o que investigar. Para testar a hipótese, repita a mesma cena com e sem a captura.

<details>
<summary>Selecionar um processo, navegar na linha do tempo e ampliar um trecho</summary>

- Escolha **Sistema** e uma métrica para consultar um sensor. Selecione um executável com seu PID para ver CPU, RAM, GPU, VRAM, disco ou rede desse processo.
- Selecione um processo e posicione o cursor em um momento em que ele estava ativo. O rodapé mostra o pai, a hora de criação e os serviços. Quando o Windows fornece os contadores, as opções de VRAM incluem a soma e cada adaptador identificado no log.
- Clique no gráfico ou em um evento da linha do tempo para mudar o cursor. Confira a hora de cada ranking, que pode ser anterior ao cursor. Os líderes representam o consumo agregado por executável. Passe o mouse sobre uma linha para consultar os nomes abreviados no rodapé.
- Arraste no gráfico para selecionar um trecho. A roda do mouse e os botões de zoom ajustam o intervalo. **Tudo** recupera a sessão inteira. A roda sobre a linha do tempo percorre os eventos. Se a lista atingir 8.192 eventos, amplie o trecho de interesse.

O gráfico resume os pontos para exibição. As estatísticas usam as leituras originais.

</details>

### Comparar mostradores

Clique em **Comparar** e escolha cada mostrador do mesmo log. O gráfico aceita **até seis curvas e duas escalas**. Cada curva recebe uma cor. Para reproduzir o exemplo, marque **Uso da CPU**, **Atividade da GPU** e **FPS do aplicativo**. Confira a origem e o PID para escolher o jogo correto.

[![Seletor Comparar com busca, categorias e três mostradores selecionados. O eixo esquerdo usa porcentagem e o direito usa FPS](docs/screenshots/comparar-mostradores.png)](docs/screenshots/comparar-mostradores.png)

- **Encontrar uma leitura.** Filtre por categoria ou busque por nome, origem ou unidade. A lista **No gráfico** mantém as escolhas visíveis enquanto você pesquisa.
- **Escolher a principal.** Clique no mostrador em **No gráfico**. Ao comparar um aplicativo com o sistema, a métrica do processo é a principal. Use **×** para remover uma curva ou deixe uma só marcada para voltar à visualização individual.
- **Confirmar a seleção.** **Aplicar** preserva o período e o cursor. **Cancelar** descarta as alterações. No gráfico, clique na legenda para ocultar ou exibir uma curva. Passe o mouse sobre ela para ver a origem, a hora e as estatísticas na unidade original.
- **Conferir os horários.** Cada sensor pode ter um intervalo de coleta diferente. O cursor informa a diferença máxima entre o instante selecionado e as leituras exibidas. Confira também a hora de cada ranking.

<details>
<summary>Exemplo em tema claro · Leitura de disco e upload em MB/s com CPU em %</summary>

Rede e disco podem ocupar eixos separados em Mbps e MiB/s. Ative **Mostrar taxas em MB/s** para colocá-los no mesmo eixo. O ARGOS faz essa conversão automaticamente quando precisa do segundo eixo para outra unidade. A conversão vale apenas para o gráfico.

[![Analisador no tema claro com leitura do SSD e upload em MB/s à esquerda e uso da CPU em porcentagem à direita](docs/screenshots/rede-disco-cpu.png)](docs/screenshots/rede-disco-cpu.png)

</details>

### Exportar para uma planilha

Arraste no gráfico para selecionar o intervalo e use **Exportar intervalo → Série CSV**. O arquivo `serie.csv` contém **somente a série principal**, na unidade original, com hora, milissegundos, origem, unidade, valor e estado. Para exportar outra curva, torne-a principal em **Comparar**. Na planilha, use UTF-8, delimitador ponto e vírgula e vírgula decimal.

### Compartilhar com um agente de IA

Selecione o intervalo e a métrica de interesse. Em **Exportar intervalo → Resumo para IA**, salve `analise-ia.txt`. O arquivo inclui um guia de interpretação, inventário, dados de integridade da sessão, estatísticas e até 24 faixas de tempo da série em foco. Você escolhe o agente e envia o arquivo por conta própria.

> **Privacidade.** Revise nomes de programas, identificadores e destinos de rede antes de compartilhar. O resumo omite os campos opcionais de caminho e opções de execução. Mesmo no modo **Apenas sensores**, a origem de uma métrica pode identificar uma interface, um PID ou um destino de ping.

Descreva o sintoma e indique o horário aproximado. Se precisar investigar cada amostra, inclua o CSV da série ou o `log.txt` com as regras de leitura e a linha do tempo.

**Exemplo de pergunta para a sessão de demonstração**

> O FPS caiu por volta das 20:15:31. Como variaram CPU, GPU e consumo por processo antes, durante e depois da queda? Aponte lacunas nas leituras, separe observações de hipóteses e sugira um teste para confirmar a causa.

<details>
<summary>Como interpretar os indicadores do resumo</summary>

O filtro de PID restringe a tendência e os eventos da linha do tempo próximos ao cursor e aos extremos. Os rankings e destaques automáticos consideram o período selecionado inteiro.

- **Perfis** mostram até 16 instâncias de processos, priorizando a seleção, o ARGOS, os aplicativos acompanhados em FPS e os principais consumidores. Cada perfil usa o trecho em que a instância foi observada. As temperaturas são do sistema durante esse trecho.
- **Consumo do ARGOS** mostra a média e o pico de CPU e RAM privada residente do processo principal quando a coleta inclui processos. O serviço de temperatura fica de fora. O log registra o PID do coletor. Para sessões anteriores, o resumo identifica o executável pelo nome apenas quando há um único candidato.
- **Integridade da telemetria** mostra até 32 ocorrências por duração. O resumo considera o primeiro trecho com falha, o maior e o último encerrados e o último sem retorno por série. Mudanças de motivo ou destino, perdas na fila e lacunas acima de 5 s separam os episódios. Para o mesmo destino ICMP, o ARGOS desconta a pausa anunciada pela sonda anterior. A duração termina na próxima leitura válida ou, se o retorno não for observado, na última ausência registrada.
- **Tentativas de coleta** separam as operações que falharam dos ciclos de espera e suspensão. A contagem é por série. Disco e rede podem compartilhar uma única chamada ao Windows. O log identifica a função ETW e, quando disponível, o código Win32. Nos logs de teste que omitem essa informação, a etapa pode ficar indeterminada.
- **Coincidência temporal** indica se houve falhas de FPS, descoberta de ping, GPM ou ETW por aplicativo durante a execução observada de um processo conhecido do EA AntiCheat, Easy Anti-Cheat ou BattlEye. O ARGOS compara nomes e horários na linha do tempo. Os extremos indicam a primeira e a última ocorrência observadas. Esses dados, por si só, não identificam quem negou uma operação.
- **Estado do FPS** em `estado_fps` separa a inicialização, a ausência de atividade detectada após 10 s sem o primeiro quadro, as pausas após atividade e os erros. O bloqueio da sessão depende da confirmação do Windows. Um simples `pendente` permanece sem diagnóstico.
- **Retomada da captura** em `recuperação_ETW` relaciona a primeira origem com erro, a última observação desse erro, a primeira espera ou sonda sem resposta e a primeira leitura válida. Compare os PIDs. Se a primeira medição veio de outro processo, o retorno no jogo anterior permanece sem confirmação. Perdas na fila interrompem a correlação.
- **Memória do ARGOS** em `memória_argos` compara as médias de RAM privada residente do primeiro e do último minuto do recorte. Exige pelo menos dois minutos e leituras da mesma instância nas duas janelas. A variação isolada não comprova vazamento.
- **WebView2** em `webview2` identifica o aplicativo por trás de até dez subprocessos com maior consumo acumulado de CPU. O ARGOS acompanha as instâncias pelos vínculos de pai, nome e criação em UTC. Um vínculo ausente ou incoerente aparece como `?`. O ranking por executável permanece separado para evitar dupla contagem.
- **Distribuição de FPS** conta janelas de média móvel em cinco faixas e mostra a porcentagem com pelo menos 60 FPS. As contagens de picos de tempo de quadro são cumulativas a partir de 33,33, 50, 100 e 200 ms. Uma janela com pico de 250 ms entra nas quatro contagens. Várias janelas podem corresponder ao mesmo episódio.
- **Destaques** cruzam até 20 ocorrências com leituras de até 500 ms antes e depois, dentro do período selecionado. Incluem intervalos de quadro a partir de 33,33 ms, mudanças no contador WHEA e picos de uso. Valores próximos no tempo ajudam a investigar um sintoma. A coincidência por si só não determina a causa.
- **Cobertura** divide o número de leituras válidas pelo total de observações. Quando há inventário de processos, o visualizador considera apenas leituras dentro da execução observada do PID, inclusive no gráfico e no CSV. Se o Windows reutilizou o PID, a série agrega os períodos de todas as instâncias e o perfil mostra cada uma separadamente. Abaixo de 80% de cobertura de ping, interprete a média com cautela. Uma ausência pode significar que ainda faltava identificar o destino. Séries inteiramente vazias ficam agrupadas por métrica e último estado em `sem_dados`.
- **Rede** compara o maior pico atribuído a um aplicativo com as médias de download e upload por interface no intervalo observado. O aplicativo soma envio e recebimento em todas as interfaces. Em logs antigos a janela é aproximada e pode refletir a entrega de vários lotes juntos.
- **Latência** separa o RTT TCP das sondas ICMP em `rede_método`. A taxa de resposta ICMP divide as respostas pela soma de respostas e expirações registradas. As esperas, os erros locais e as medições pendentes ficam fora desse cálculo. Consulte `rede_alvo` para comparar médias e cobertura por destino. Quando há vários destinos ou métodos, o relatório omite a média conjunta e as faixas agregadas da série de ping.
- **Confiança do ping** estima a representatividade das amostras para cada destino. Sem respostas, o resultado é `sem medição`. Menos de 10 leituras válidas ou cobertura inferior a 80% indicam confiança baixa. Alta exige pelo menos 30 respostas ICMP, 95% de cobertura e um único trecho. As demais medições com método conhecido recebem confiança moderada. Sem método, a confiança fica indeterminada. O painel considera o trecho atual e o relatório considera o recorte. Mesmo uma boa amostra pode pertencer a uma conexão auxiliar.
- **Volumes por dispositivo** estimam download e upload em MB e leitura e escrita em MiB. Cada taxa se aplica ao intervalo desde a leitura válida anterior. Se uma das bordas do recorte cair entre duas leituras, o relatório soma apenas a fração sobreposta, inclusive para a energia em Wh. O gráfico e o CSV mantêm apenas os pontos do recorte. Ausências e saltos acima de 5 s interrompem a soma. O relatório mostra o tempo coberto. Nos rankings por processo, cobertura temporal abaixo de 80% recebe um aviso de resultado parcial.
- **P95 e P99** indicam os valores que pelo menos 95% e 99% das leituras válidas, respectivamente, ficaram sem ultrapassar. Uma faixa como `13.47..13.49` delimita o percentil quando o ARGOS agrupou os valores para limitar o uso de memória.
- **Tempo em alta** soma os intervalos entre leituras consecutivas no limiar ou acima dele, com distância máxima de 2 s. O relatório mostra o limiar, a quantidade de leituras, a duração total e o maior trecho contínuo. Um pico isolado conta como uma leitura e zero milissegundos. Os limites de referência, como 90% de CPU ou 80 °C, servem para localizar trechos de interesse.
- **Consumo acumulado** mostra até cinco líderes por recurso, considerando inclusive processos que nunca apareceram nos três primeiros a cada instante. CPU e GPU usam segundos equivalentes a 100%, RAM e VRAM usam a média ponderada no tempo coberto, disco usa MiB e rede usa MB. O cálculo considera o intervalo que termina em cada leitura, descarta falhas e saltos acima de 5 s e não extrapola o final do recorte. O ranking de GPU mantém as instâncias separadas, pois os motores podem funcionar em paralelo.

</details>

### Como ler os dados brutos

Use a coluna `ms` para ordenar as amostras e correlacionar eventos, inclusive à meia-noite. Os lotes podem chegar fora de ordem. Cada linha `apps` inicia um ciclo. `presente` indica que o processo já estava ativo. `abriu` e `fechou` marcam a primeira observação da mudança. Processos curtos podem passar despercebidos. O menu mantém os últimos 64 eventos.

<details>
<summary>Formato das linhas, amostras agrupadas, rede e consumo por processo</summary>

No esquema 6, a coluna final de um sensor pode agrupar estados ou números idênticos, inclusive zeros. Os deslocamentos em milissegundos partem sempre da primeira leitura. Uma linha em `1000` com `201,406` representa leituras em `1000`, `1201` e `1406` ms. O visualizador e o CSV recuperam cada horário. Valores de apresentação e da rede do aplicativo continuam individuais. A gravação descarrega os grupos a cada segundo e mantém o arquivo legível durante a coleta. Use o analisador da versão 0.6.0 ou posterior para ler os novos arquivos.

Para séries `present-*`, o ARGOS consolida atualizações da mesma janela antes de gravá-la. A última janela pode ficar pendente até chegar a próxima ou a coleta terminar. Ao abrir um log anterior, o analisador usa a última revisão de cada combinação de métrica, origem, unidade e milissegundo no gráfico, no CSV e no resumo. O tempo de quadro representa o maior intervalo da janela.

A linha `alvo` registra a origem, um código de destino válido apenas na sessão e o método de medição. O código zero indica destino sem identificação. TCP usa o tempo de ida e volta informado pelo Windows. Para UDP, o ARGOS tenta uma sonda ICMP ao endereço observado, que pode pertencer a um intermediário ou outro jogador. Falhas de resposta ICMP não medem perda de pacotes da partida.

A linha `janela-rede` informa o início e o fim da medição por processo em milissegundos. O ARGOS usa o horário dos eventos ETW e aguarda dois ciclos de aproximadamente 1 s no painel e três durante o log com processos. Quando dois ou mais eventos chegam tarde no mesmo ciclo, o ARGOS acrescenta uma janela de espera, até o máximo de quatro. Após 30 ciclos sem precisar da extensão, ele combina dois intervalos consecutivos e reduz a espera em um ciclo. O cálculo usa a duração real e inclui a parte da janela dentro do recorte mesmo quando o resultado é publicado depois. A hora da linha `top` indica quando o resultado ficou disponível. As janelas ainda abertas ao encerrar a coleta ficam fora dos totais.

A linha `rede-atraso` registra quantos eventos chegaram após o fechamento da janela, os bytes excluídos e o maior atraso observado nesses descartes. Também informa quantos eventos e bytes entraram na janela graças à extensão. Esses bytes já estão na medição. Perdas de eventos informadas pelo Windows invalidam os intervalos afetados. A integridade da fila de gravação e a cobertura dos sensores são medidas separadamente.

O campo `PPID` identifica o processo pai e `criação_UTC` indica quando o Windows criou o processo observado. O nome do pai pode ser desconhecido (`?`) se ele já saiu ou se o PID foi reutilizado. A linha `serviços` atualiza a lista de serviços hospedados. A lista indica uma associação e o consumo pertence ao processo inteiro.

A linha `app` traz os valores iniciais ou alterados por PID. Um PID ativo sem linha no ciclo mantém o estado anterior. Reinicie o estado se o PID for reutilizado. Um ponto mantém o valor anterior do campo, seja por repetição exata ou por falta de uma nova coleta daquele recurso. Um traço indica ausência de leitura. Conte a amostra de cada recurso nos ciclos com `top` correspondente. Estados como **sem permissão** ficam fora das médias. O zero é uma leitura válida.

A última coluna de `app` usa `LUID/índice_físico=MiB` para a VRAM dedicada por adaptador. Cruze o LUID com a linha de GPU do inventário da mesma sessão. Cada lista substitui a anterior, `.` mantém a distribuição e `-` limpa os dados. A atribuição do Windows a processos pode divergir do uso físico indicado pelo driver de uma placa.

</details>

## Métricas e permissões

Os gráficos mostram o valor atual e o mínimo, máximo e média das amostras válidas no período escolhido. Leituras ausentes deixam lacunas. **N/D** indica indisponibilidade e um **0** registrado representa uma leitura válida.

### Aplicativos com maior consumo

Em **Sensores (F2) → Apps**, ative cada recurso que quiser acompanhar. O modo **Ranking** mostra até três executáveis em ordem de consumo, conforme o espaço da célula. Em **Valor** ou numa lista com outros sensores, aparece o primeiro colocado de cada recurso. A grade salva a escolha do sensor, a cor e o apelido. Os dois modos de log que coletam processos registram os nomes dos executáveis.

O ARGOS soma processos com o mesmo nome de executável, incluindo instâncias de pastas diferentes. Cada recurso tem sua própria classificação. Um navegador pode liderar em RAM enquanto um jogo ocupa o primeiro lugar em GPU.

| Sensor | Medida da amostra atual |
| --- | --- |
| RAM | Memória física privada residente, em MiB ou GiB. |
| VRAM | Memória dedicada atribuída aos processos pelo Windows, somada entre placas, em MiB ou GiB. |
| CPU | Tempo de processamento desde a leitura anterior, em porcentagem da capacidade total dos processadores lógicos. |
| GPU | Uso percentual do motor mais ocupado pelo app. Processos do mesmo app são somados por motor e por placa antes de escolher o maior valor. |
| Disco | Leitura e escrita físicas somadas em todos os discos, em KiB/s ou MiB/s, atribuídas pela thread que pediu a operação. |
| Rede | Envio e recebimento TCP e UDP em todas as interfaces, em kbps ou Mbps, excluindo endereços de loopback. |

Fora de um log com processos, os rankings não mantêm histórico. Após três segundos sem pedidos de atualização do painel, a coleta por aplicativo pausa. Se o painel tiver sensores de disco ou rede por aplicativo, o ARGOS tenta manter a sessão ETW em pausa e descarta os contadores. Os rankings recomeçam com novas medições ao exibir o painel ou iniciar um log com processos.

RAM, VRAM, CPU e GPU seguem o intervalo de **Coleta**. Os primeiros cálculos de CPU e GPU precisam de duas amostras. GPU e VRAM dependem dos contadores do driver no Windows. Disco e rede usam os eventos de kernel do Windows (ETW) em janelas de aproximadamente 1 s e podem exigir elevação. Se o painel solicitar, abra o ARGOS como administrador. Eventos de processos e threads que já terminaram podem ficar fora da contagem.

**Sem atividade** indica que nenhum consumo positivo foi atribuído na janela. **N/D** indica leitura indisponível. A coleta por aplicativo é interrompida quando todos os sensores de Apps estão desativados e nenhum log solicita os dados dos processos.

Ao alternar entre disco, rede e os dois recursos, o ARGOS solicita ao Windows a [atualização da sessão ETW](https://learn.microsoft.com/windows/win32/api/evntrace/nf-evntrace-controltracew) enquanto ela estiver ativa. Se o Windows negar a inclusão de um recurso, o que já estava ativo continua disponível. Iniciar um log com processos reinicia os contadores de disco e rede e descarta eventos anteriores ao início dessa coleta.

### Temperatura e potência da CPU

Em **Sensores → CPU**, a temperatura vem do sensor de controle `Tctl` em AMD Zen das famílias `17h`, `19h` e `1Ah`, ou do sensor digital do pacote em CPUs Intel compatíveis. A potência em watts é a média do pacote entre duas leituras do contador de energia. Em **Sensores → Memória**, a RAM disponível inclui memória em espera que o Windows pode reutilizar. [Intel RAPL](https://www.intel.com/content/www/us/en/developer/articles/technical/software-security-guidance/advisory-guidance/running-average-power-limit-energy-reporting.html) · [Memória física no Windows](https://learn.microsoft.com/pt-br/windows/win32/api/sysinfoapi/ns-sysinfoapi-memorystatusex)

Para temperatura e potência, o instalador provisiona o driver assinado **PawnIO** e o serviço local **ARGOS Sensor de CPU** em hardware compatível. O serviço inicia sob demanda e o painel pode consultá-lo com as permissões normais da conta. Se um sensor ficar indisponível, veja o motivo em **Sensores → CPU**. Na lista de aplicativos do Windows, **ARGOS Sensor de CPU** e **PawnIO** têm entradas próprias. O driver pode ser usado por outros programas. [Driver PawnIO](https://pawnio.eu/)

### Temperatura da GPU e escala dos gráficos

Nas placas NVIDIA, o ARGOS usa apenas `nvmlDeviceGetTemperatureV`. Com a temperatura selecionada no painel, cada ciclo faz uma consulta por GPU NVIDIA monitorada. O log usa a mesma leitura. Se o driver não oferecer essa função, a temperatura fica indisponível.

Os gráficos de temperatura da CPU e da GPU usam escala fixa de **0 a 100 °C** no painel e no analisador de logs. Um valor fora da escala interrompe o traçado naquele ponto. O cursor do analisador, o arquivo de log, o CSV e as estatísticas preservam a leitura original.

### Bateria e carregador

Em **Sensores → Sistema**, escolha as métricas de **Bateria** e **Carregador**. O painel inicia a coleta quando existe uma métrica de energia selecionada. A leitura roda em segundo plano, a cada segundo. A consulta USB HID só ocorre quando há um sensor de tensão, corrente ou potência do carregador selecionado.

- **Bateria.** Potência e corrente têm sinal positivo durante a carga e negativo durante a descarga. Com uma bateria, o ARGOS calcula a corrente em A dividindo a potência em W pela tensão em V do mesmo ciclo. **Consumo da bateria** e **Potência de carga da bateria** mostram separadamente cada sentido em W.
- **Capacidade e saúde.** O nível relaciona a energia restante à capacidade de carga completa. A saúde relaciona a capacidade de carga completa à capacidade de projeto. Se o driver informar apenas unidades relativas, o ARGOS omite os watts e os Wh. Com várias baterias, soma valores absolutos compatíveis e deixa tensão, corrente e ciclos individuais indisponíveis.
- **Carregador.** Alimentação externa e bateria em carga são estados independentes, com 1 para sim e 0 para não. A tensão, a corrente e a potência ativa do carregador exigem um dispositivo USB HID que identifique o carregador e forneça cada medição. Esses sensores podem ficar indisponíveis mesmo com o notebook ligado à tomada. A potência da bateria sozinha não permite medir o consumo total na tomada.
- **Logs.** O relatório estima energia em Wh para os fluxos de carga, descarga e potência ativa do carregador selecionados, com a cobertura de cada série. Descarta da integração os intervalos com leituras ausentes ou separados por mais de cinco segundos. O log preserva os valores originais.

### FPS e tempos de quadro

O ARGOS prepara as sessões de FPS, descoberta de ping e disco ou rede por aplicativo conforme a configuração do painel, antes de consultar os drivers de vídeo. Para medir um jogo que coincide com restrições de acesso do Windows, abra o ARGOS antes do jogo. Se o disco e a rede por aplicativo forem usados apenas no log, inicie também o log com processos antes de abrir o jogo.

Ao mudar de aplicativo, o ARGOS atualiza os [filtros de processo do ETW](https://learn.microsoft.com/en-us/windows/win32/api/evntrace/nf-evntrace-enabletraceex2) na sessão ativa. A medição recomeça com o novo processo e descarta quadros e tempos de GPU anteriores à troca. O encerramento do processo interrompe a coleta de FPS e ping, inclusive enquanto o painel está em foco. Se você fixou o aplicativo pelo PID, selecione a nova instância quando reabrir o jogo.

Em caso de falha, o log distingue a abertura do processo, o controle de exclusividade, o início ou a limpeza da sessão, a configuração dos provedores e a leitura de eventos. Quando disponível, inclui a função e o código do Windows. Se o Windows negar acesso à sessão ETW de FPS, o ARGOS tenta novamente após 5, 10, 20 e 40 segundos e depois a cada 60 segundos. Trocar de janela preserva a espera. A recuperação depende de o Windows autorizar a captura. Se a falha ocorrer ao abrir o processo (`OpenProcess`), o acompanhamento dessa instância fica suspenso.

Enquanto aguarda os primeiros quadros, o ARGOS identifica a inicialização. Após observar apresentações bem-sucedidas, ele distingue uma pausa curta de uma possível ociosidade. Essa indicação exige pelo menos 10 s sem novas apresentações, sem chamadas de apresentação em andamento. A ausência de quadros, por si só, não confirma travamento, inatividade do usuário ou falha de captura.

Os contadores avançados NVIDIA GPM podem ser reinicializados após erros repetidos, independentemente das leituras básicas de temperatura, potência e utilização.

Abra **Sensores → FPS → Aplicativo monitorado** para seguir o aplicativo em foco, selecionar um processo ou desativar a captura. A escolha do processo e a visibilidade dos gráficos são independentes. O ARGOS preserva o último aplicativo acompanhado enquanto você interage com o painel. O **Teto do gráfico** ajusta a escala, que começa em 360 FPS.

A captura usa ETW para acompanhar chamadas `Present()` do DXGI e do Direct3D 9. A sessão requer privilégios de administrador ou uma conta no grupo **Performance Log Users**. Se o painel pedir elevação, use **Preferências → Sempre abrir como administrador** para solicitar a confirmação do Windows a cada sessão. [Permissões do ETW](https://learn.microsoft.com/en-us/windows/win32/api/evntrace/nf-evntrace-starttracew#return-value)

| Gráfico | O que mede |
| --- | --- |
| **FPS do aplicativo** | Taxa das apresentações bem-sucedidas na cadeia de apresentação mais ativa do processo, numa janela de até 1 s. |
| **FPS 1% Low** | Inverso do tempo médio dos 1% de intervalos mais lentos em até 10 s. Requer ao menos 100 intervalos da mesma cadeia. |
| **GPU Busy** | Média de tempo ocupado pelos pacotes de GPU correlacionados às apresentações, em ms por intervalo entre apresentações. Depende dos eventos fornecidos pelo driver. |
| **Intervalo entre quadros (pico)** | Maior intervalo entre os inícios de duas chamadas `Present()` em cada janela de amostragem. Eventos entregues em lote pelo ETW entram no histórico pelo horário do evento. |
| **Tempo em Present() (pico)** | Maior tempo que a thread passou dentro da chamada `Present()` em cada janela de amostragem. |

Em **Sensores → FPS**, confira **Avanço da curva** após cinco segundos de captura. A 200 ms, o painel solicita até cinco atualizações por segundo. O FPS mantém a média móvel de um segundo. O Windows pode entregar os eventos de apresentação em lotes. Entre lotes, o mostrador mantém o último valor enquanto a captura confirma atividade. O ARGOS preserva os horários dos eventos, sem repetir pontos na curva ou nas estatísticas. Quando a captura indica uma pausa, o mostrador volta a exibir um traço.

Essas leituras descrevem as apresentações feitas pelo aplicativo. A contagem de quadros efetivamente exibidos e a geração de quadros pelo driver exigem outras fontes de eventos. GPU Busy é uma média e pode ficar indisponível dependendo do agendamento da GPU.

O intervalo do painel define a frequência solicitada de coleta. O tempo da consulta, a resolução dos contadores, os drivers e a entrega de eventos podem limitar a frequência efetiva. A descoberta de dispositivos e a renovação de DNS têm ritmos próprios.

<details>
<summary>Detalhes dos sensores de GPU, rede e armazenamento</summary>

O painel lista as placas detectadas pelo Windows. Em **Sensores → GPUs monitoradas**, a seleção automática usa a primeira placa compatível, com preferência pela NVIDIA. Sem sensores de GPU em nenhuma página da grade, a seleção automática dispensa as duas bibliotecas. Uma seleção manual mantém as placas escolhidas em coleta, inclusive ao mudar de página. Ao retirar a última placa de um fabricante do monitoramento, o ARGOS encerra a sessão desse driver e preserva as leituras das demais placas.

- **NVIDIA e AMD Radeon.** O ARGOS usa NVML e ADLX dos respectivos drivers. Na Radeon, lê as métricas atuais diretamente e mantém o histórico no próprio ARGOS. Em Radeon, o painel mostra **RAM compartilhada da GPU** em um gráfico próprio e usa os contadores do Windows para os motores de vídeo, inclusive quando codificação e decodificação compartilham um motor. O Windows pode expor esses contadores apenas depois que um aplicativo começar a usá-los. [NVIDIA NVML](https://docs.nvidia.com/deploy/nvml-api/latest/api/group__nvmlDeviceQueries.html) · [AMD ADLX](https://gpuopen.com/manuals/adlx/adlx-sdk-references/adlx-interfaces/performance-monitoring/iadlxgpumetrics/) · [Motores de GPU no Windows](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmdt/ne-d3dkmdt-dxgk_engine_type)
- **Intel integrada e dedicada.** O ARGOS associa cada placa aos contadores do Windows pelo identificador de adaptador (LUID). A atividade acompanha o motor mais ocupado. Memória dedicada e RAM compartilhada são séries independentes. Os motores de vídeo, a temperatura e os clocks dependem das métricas expostas pelo driver. O ARGOS não converte potência relativa em watts.
- **Ping do aplicativo.** Em **Sensores → Rede → Ping**, o ARGOS acompanha o aplicativo definido no menu de FPS ou segue o aplicativo em foco. A descoberta do destino por ETW pode exigir privilégios de administrador. A coleta segue o intervalo do painel e usa o RTT fornecido pelo Windows para TCP ou uma sonda ICMP para o IP observado no tráfego UDP. Quando o Windows não registra uma nova medição de RTT TCP, o gráfico deixa uma lacuna. O IP mostrado pode ser de um jogador, relay ou servidor. O menu **Rede** mostra o destino, o método e o motivo de indisponibilidade. [RTT do TCP no Windows](https://learn.microsoft.com/en-us/windows/win32/api/tcpestats/ns-tcpestats-tcp_estats_path_rod_v0) · [Sondagem ICMP](https://learn.microsoft.com/en-us/windows/win32/api/icmpapi/)
- **Descoberta de ping.** Quando a descoberta por ETW falha, o log identifica o erro local e a fase da tentativa, sem incluir o endereço remoto nesse diagnóstico. A leitura fica indisponível e não entra na contagem de sondas ICMP. A sessão é reaproveitada nas trocas de aplicativo. Cada troca descarta destinos e eventos anteriores à seleção.
- **Destinos sem resposta.** Após cinco expirações ICMP consecutivas no ping do aplicativo, a espera mínima para esse destino passa a 2, 4, 8, 16 e depois 30 segundos. Uma resposta restabelece o ritmo normal. O ARGOS continua observando o tráfego. Em fluxos UDP com atividade semelhante, ele reduz a prioridade do destino silencioso. A escolha considera primeiro a atividade bidirecional do aplicativo.
- **Ping personalizado.** Em **Sensores → Rede → Ping personalizado → Editar endereços…**, adicione até quatro destinos IPv4, IPv6 ou nomes de host, um por linha. O gráfico mostra uma curva por destino. Cada destino ativo recebe até cinco sondagens ICMP por segundo em 200 ms ou dez em 100 ms. O ARGOS aguarda o fim da sondagem anterior antes de iniciar a próxima para o mesmo destino. Destinos sem resposta deixam lacunas. Se a renovação do DNS falhar, as sondagens daquele nome ficam suspensas até uma nova resolução bem-sucedida.
- **Jitter e perda de respostas.** O painel considera as últimas 30 tentativas ICMP. O jitter mede a variação absoluta média entre respostas consecutivas. A perda considera expirações e exclui erros locais e de DNS. Se nenhuma sonda na janela recebeu resposta, a taxa fica indisponível e o resumo identifica o destino silencioso. A medida descreve somente as sondagens ICMP. O RTT de TCP não fornece essa taxa.
- **Download e upload.** Selecione o adaptador físico em **Sensores → Rede → Interface de rede**. As taxas em Mbps incluem todo o tráfego da interface, inclusive o da rede local. A escala usa a velocidade do link, quando informada pelo Windows, ou o maior valor do histórico. Trocar de interface reinicia o histórico dessas taxas. [Contadores de interface](https://learn.microsoft.com/en-us/windows/win32/api/netioapi/ns-netioapi-mib_if_row2)
- **Armazenamento.** Em **Sensores → Armazenamento**, selecione os volumes locais, como `C:` e `D:`. Leitura e escrita usam MiB/s. Atividade indica a fração do tempo em operações de E/S. Espaço ocupado indica a fração da capacidade em uso. [Contadores de E/S](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntdddisk/ns-ntdddisk-_disk_performance) · [Capacidade do volume](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getdiskspaceinformationw)

</details>

## Compilar do código-fonte

Use o **Rust estável** com o alvo `x86_64-pc-windows-msvc`, as ferramentas de compilação C++ da Microsoft e o SDK do Windows. Na raiz do repositório, execute os comandos abaixo em PowerShell. [Instalar Rust](https://www.rust-lang.org/tools/install) · [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/#build-tools-for-visual-studio)

```powershell
rustup target add x86_64-pc-windows-msvc
cargo build --release --locked --target x86_64-pc-windows-msvc

$argos = '.\target\x86_64-pc-windows-msvc\release\argos.exe'
& $argos gui
```

A interface usa Win32 e GDI via `windows-sys`. A compilação para MSVC incorpora o runtime C e a telemetria de GPU carrega as bibliotecas fornecidas pelos drivers. [Rust for Windows](https://github.com/microsoft/windows-rs)

### Gerar o instalador

Use o Inno Setup 6.7 ou mais recente. Se `ISCC.exe` estiver no `PATH`, execute `.\packaging\build.ps1` sem parâmetros. Caso contrário, informe o caminho do compilador. [Inno Setup](https://jrsoftware.org/inno-setup/downloads)

```powershell
.\packaging\build.ps1 -InnoCompiler 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe'
```

O instalador gerado fica em `target\dist\ARGOS-Setup.exe`.

## Diagnóstico no console

Com a variável `$argos` definida como no exemplo de [compilação](#compilar-do-código-fonte), execute a sonda no mesmo terminal. Sem argumentos, o executável lista o inventário do sistema e consulta as GPUs NVIDIA, AMD Radeon e Intel encontradas. Use `--gpu 0` ou `--gpu nvidia:0` para selecionar a primeira NVIDIA, `--gpu amd:0` para a primeira Radeon ou `--gpu intel:0` para a primeira Intel. Os mesmos índices funcionam com `gui` e `watch`.

```powershell
& $argos
& $argos --gpu 0 --samples 5 --interval-ms 1000
& $argos --gpu intel:0
& $argos --help
```

### Contadores NVIDIA GPM

Em GPUs compatíveis, a sonda lê cinco contadores a partir de duas amostras. O intervalo padrão é de 1 s e o mínimo é de 101 ms. Se uma leitura falhar, o console informa o motivo disponível. [Contadores GPM](https://docs.nvidia.com/deploy/nvml-api/latest/api/group__nvmlGpmEnums.html) · [Amostragem GPM](https://docs.nvidia.com/deploy/nvml-api/latest/api/group__nvmlGpmFunctions.html)

| ID | Contador | Significado |
| --- | --- | --- |
| 2 | SMs ativos | Percentual de SMs ocupados. |
| 3 | Ocupação de warps | Warps ativos em relação ao máximo teórico dos SMs. |
| 5 | Atividade Tensor | Fração do tempo em que os SMs executaram operações Tensor. |
| 10 | Uso da banda da VRAM | Fração da largura de banda teórica da VRAM utilizada. |
| 12 | Atividade FP32 | Fração do tempo em que os SMs executaram operações FP32 fora das unidades Tensor. |

Para avaliar a resposta dos contadores, compare as leituras em repouso e sob cargas estáveis de FP32 e Tensor, em execuções separadas. Em drivers que oferecem GPM no `nvidia-smi`, use `nvidia-smi dmon -i 0 -c 5 -d 1 --gpm-metrics 2,3,5,10,12 --gpm-options d` para uma comparação com a ferramenta da NVIDIA. [NVIDIA System Management Interface](https://docs.nvidia.com/deploy/nvidia-smi/index.html)

## Coleta contínua

```powershell
& $argos watch
& $argos watch --gpu 0 --gpu-interval-ms 500 --duration-secs 20
& $argos watch --help
```

O modo `watch` acompanha CPU, RAM, sensores de GPU e, quando detectada, a bateria no terminal. Cada grupo começa em 1 s e pode ter seu próprio intervalo. Para acompanhar várias GPUs, repita `--gpu`, por exemplo `watch --gpu 0 --gpu amd:0`. O histórico retém até 5 minutos por grupo. A saída usa o tempo decorrido desde o início da coleta. Pressione `Ctrl+C` ou use `--duration-secs` para encerrar e ver o resumo.

<details>
<summary>Resultados da validação inicial</summary>

- **Coleta contínua.** Em uma sessão de **30 min e 5 s** com cadência de 1 s por grupo e saída redirecionada, cada grupo reteve 298 das 300 amostras possíveis na janela final. O processo usou em média **0,082% de um processador lógico** e chegou a **31,35 MiB de memória residente**. Os valores se referem a essa execução do modo console.
- **Contadores GPM.** A RTX 5060 Ti de 16 GB retornou os cinco contadores com Windows 11 build 26320 e driver NVIDIA 621.14 em modo WDDM. O teste rodou com conta padrão e registrou a atividade normal da máquina em janelas de 1 s e 101 ms.

</details>

## Roadmap e contribuições

O ARGOS está em desenvolvimento. A validação da precisão sob cargas controladas e a medição do impacto do painel nos tempos de quadro de jogos seguem no planejamento. Contadores de RT Cores, cache L2 e tempo de GPU por quadro estão em investigação. [Roadmap do ARGOS](ROADMAP.md)

Para relatar um problema, inclua a versão do ARGOS, a versão e a build do Windows, o hardware e o driver envolvidos, o sensor afetado e os passos para reproduzir. Para sugerir um recurso, descreva como você o usaria. [Issues do ARGOS](https://github.com/MrDoom11/ARGOS/issues)

## Licença

O código do ARGOS é distribuído sob a licença **MIT**. Os módulos PawnIO incluídos no instalador seguem a **LGPL 2.1 ou posterior**, com avisos e fontes correspondentes no pacote. [Licença do ARGOS](LICENSE) · [Avisos do PawnIO](packaging/pawnio/NOTICE.txt)
