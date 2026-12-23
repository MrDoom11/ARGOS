<p align="center">
  <img src="docs/assets/argos.png" alt="Emblema do ARGOS" width="112" height="112">
</p>

<h1 align="center">ARGOS</h1>

<p align="center"><strong>Monitor de hardware em tempo real para Windows</strong></p>

<p align="center">
  Acompanhe CPU, GPU, memória, FPS, rede e armazenamento em uma janela personalizável, pensada para o segundo monitor.
</p>

<p align="center">
  <a href="https://github.com/MrDoom11/ARGOS/releases/latest/download/ARGOS-Setup.exe"><strong>Baixar ARGOS para Windows x64</strong></a>
  · <a href="https://github.com/MrDoom11/ARGOS/releases">Notas das versões</a>
</p>

<p align="center">
  <a href="#instalação">Instalação</a> · <a href="#guia-do-painel">Guia do painel</a> · <a href="#métricas-e-permissões">Métricas</a> · <a href="#compilar-do-código-fonte">Compilação</a> · <a href="#diagnóstico-no-console">Diagnóstico</a> · <a href="ROADMAP.md">Roadmap</a>
</p>

![Painel do ARGOS em tema escuro com gráficos de temperatura, potência, atividade da GPU, VRAM, CPU e RAM](docs/screenshots/painel.jpg)

## O que o ARGOS monitora

O ARGOS é um aplicativo nativo escrito em Rust. Ele obtém as leituras diretamente das APIs do Windows e dos drivers de vídeo e mantém o histórico em memória no próprio computador.

| Grupo | Leituras disponíveis |
| --- | --- |
| **Processador** | Uso total, processador lógico mais ocupado, temperatura, potência média do pacote e limitação térmica informada pelo Windows. |
| **Memória** | RAM usada e disponível. |
| **Apps** | Até três aplicativos por recurso, com rankings independentes de RAM, VRAM, CPU, GPU, disco e rede. |
| **Sistema** | Eventos de hardware do WHEA-Logger registrados desde a ativação do contador. |
| **Placa de vídeo** | Uso, temperatura, potência da placa, clocks, VRAM e atividade dos motores de vídeo conforme o modelo e o driver. Nas NVIDIA compatíveis, também há limites de potência e temperatura e tráfego PCIe RX e TX. É possível acompanhar NVIDIA e Radeon ao mesmo tempo. |
| **Contadores NVIDIA GPM** | Atividade dos SMs, ocupação de warps, atividade Tensor e FP32 e uso da largura de banda da VRAM nas GPUs que expõem esses contadores. |
| **Quadros** | FPS do aplicativo, 1% Low, GPU Busy, pico do intervalo entre quadros e pico do tempo dentro de `Present()`. |
| **Rede** | Download e upload do adaptador físico escolhido, latência do aplicativo, ping personalizado para até quatro destinos, jitter e perda de respostas ICMP. |
| **Armazenamento** | Taxas e latências médias de leitura e escrita, atividade de E/S e espaço ocupado por volume local. |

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

O ARGOS consulta novas versões estáveis ao abrir. Para consultar manualmente, clique com o botão direito no painel e abra **Preferências → Atualizações → Buscar por atualizações**. Após a verificação do download, volte a **Atualizações** e escolha **Atualizar e reiniciar** ou **Atualizar ao fechar**. O agendamento vale para a sessão atual. As novidades aparecem na primeira abertura após a atualização.

Se o painel estiver aberto como administrador da mesma conta do Windows, mantenha **Sempre abrir como administrador** como preferir. O painel aguarda o atualizador confirmar a abertura com permissões normais antes de fechar para reiniciar. Ao reabrir, o ARGOS volta a seguir a preferência de elevação.

<details>
<summary>Verificação de atualizações e escolha da versão</summary>

O atualizador confere a assinatura Ed25519 do manifesto e o SHA-256 do instalador baixado.

O painel mantém uma janela por conta do Windows. Uma versão igual ou mais antiga traz o painel aberto para frente. Uma versão mais nova oferece a troca após fechá-lo. O instalador pede para fechar o painel antes de substituir a versão instalada e bloqueia a instalação sobre uma versão mais nova.

Com o painel fechado, **Somente executar** pode oferecer a escolha entre a versão instalada e a versão do pacote. Os dois modos compartilham as preferências da conta. Atualizações verificadas no modo **Somente executar** ficam no perfil do Windows e podem ser reaproveitadas pelo lançador.

</details>

## Guia do painel

Na primeira abertura, o guia rápido apresenta os controles. Se houver um segundo monitor, o ARGOS abre nele por padrão. A grade inicial mostra **uso da CPU**, **temperatura da CPU**, **RAM usada** e **FPS**. Abra o menu com o **botão direito** para ajustar a exibição.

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
| Alterar a cadência de leitura | Em **Coleta**, escolha 100, 200, 500 ou 1.000 ms. O GPM da NVIDIA exige no mínimo 101 ms. |

A coleta continua enquanto a janela estiver minimizada. Para mostrar o painel outra vez, clique no ícone do ARGOS perto do relógio. As preferências de gráficos, aparência e posição da janela ficam em `%LOCALAPPDATA%\ARGOS\dashboard-multi.cfg`. Layouts da versão 0.2.x podem ser reaproveitados na primeira abertura.

### Presets

Cada preset substitui todas as páginas da grade por uma página editável. A prévia indica as dimensões antes de confirmar. O ARGOS preserva os nomes personalizados, as cores, o intervalo de coleta, o histórico selecionado e as preferências da janela.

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

### Modo dropdown

Em **Janela**, escolha o monitor e ative o modo dropdown. O painel fica recolhido no topo e abre quando o cursor permanece na faixa de ativação. Ajuste **Largura da faixa** de 5% a 100% do monitor e **Tempo para abrir** de imediato a 1 s, em passos de 50 ms. O padrão de abertura é 150 ms. Você também pode configurar um atalho global. **Fixar aberto** mantém o painel visível. Os gráficos e a coleta continuam ativos enquanto ele estiver recolhido.

## Métricas e permissões

Os gráficos mostram o valor atual e o mínimo, máximo e média das amostras válidas no período escolhido. Leituras ausentes deixam lacunas. **N/D** indica indisponibilidade e um **0** registrado representa uma leitura válida.

### Aplicativos com maior consumo

Em **Sensores (F2) → Apps**, ative cada recurso que quiser acompanhar. O modo **Ranking** mostra até três executáveis em ordem de consumo, conforme o espaço da célula. Em **Valor** ou numa lista com outros sensores, aparece o primeiro colocado de cada recurso. Os nomes de processos ficam em memória apenas durante o uso. A grade salva a escolha do sensor, a cor e o apelido.

O ARGOS soma processos com o mesmo nome de executável, incluindo instâncias de pastas diferentes. Cada recurso tem sua própria classificação. Um navegador pode liderar em RAM enquanto um jogo ocupa o primeiro lugar em GPU.

| Sensor | Medida da amostra atual |
| --- | --- |
| RAM | Memória física privada residente, em MiB ou GiB. |
| VRAM | Memória dedicada atribuída aos processos pelo Windows, somada entre placas, em MiB ou GiB. |
| CPU | Tempo de processamento desde a leitura anterior, em porcentagem da capacidade total dos processadores lógicos. |
| GPU | Uso percentual do motor mais ocupado pelo app. Processos do mesmo app são somados por motor e por placa antes de escolher o maior valor. |
| Disco | Leitura e escrita físicas somadas em todos os discos, em KiB/s ou MiB/s, atribuídas pela thread que pediu a operação. |
| Rede | Envio e recebimento TCP e UDP em todas as interfaces, em kbps ou Mbps, excluindo endereços de loopback. |

Os rankings não mantêm histórico. Após três segundos sem pedidos de atualização do painel, a coleta por aplicativo pausa. Ela recomeça ao exibir o painel, sem interromper os históricos dos outros sensores.

RAM, VRAM, CPU e GPU seguem o intervalo de **Coleta**. Os primeiros cálculos de CPU e GPU precisam de duas amostras. GPU e VRAM dependem dos contadores do driver no Windows. Disco e rede usam os eventos de kernel do Windows (ETW) em janelas de aproximadamente 1 s e podem exigir elevação. Se o painel solicitar, abra o ARGOS como administrador. Eventos de processos e threads que já terminaram podem ficar fora da contagem.

**Sem atividade** indica que nenhum consumo positivo foi atribuído na janela. **N/D** indica leitura indisponível. Ao desativar todos os sensores de Apps, a coleta por aplicativo é interrompida.

### Temperatura e potência da CPU

Em **Sensores → CPU**, a temperatura vem do sensor de controle `Tctl` em AMD Zen das famílias `17h`, `19h` e `1Ah`, ou do sensor digital do pacote em CPUs Intel compatíveis. A potência em watts é a média do pacote entre duas leituras do contador de energia. Em **Sensores → Memória**, a RAM disponível inclui memória em espera que o Windows pode reutilizar. [Intel RAPL](https://www.intel.com/content/www/us/en/developer/articles/technical/software-security-guidance/advisory-guidance/running-average-power-limit-energy-reporting.html) · [Memória física no Windows](https://learn.microsoft.com/pt-br/windows/win32/api/sysinfoapi/ns-sysinfoapi-memorystatusex)

Para temperatura e potência, o instalador provisiona o driver assinado **PawnIO** e o serviço local **ARGOS Sensor de CPU** em hardware compatível. O serviço inicia sob demanda e o painel pode consultá-lo com as permissões normais da conta. Se um sensor ficar indisponível, veja o motivo em **Sensores → CPU**. Na lista de aplicativos do Windows, **ARGOS Sensor de CPU** e **PawnIO** têm entradas próprias. O driver pode ser usado por outros programas. [Driver PawnIO](https://pawnio.eu/)

### FPS e tempos de quadro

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
- **Ping do aplicativo.** Em **Sensores → Rede → Ping**, o ARGOS acompanha o aplicativo definido no menu de FPS ou segue o aplicativo em foco. A descoberta do destino por ETW pode exigir privilégios de administrador. A coleta segue o intervalo do painel e usa o RTT fornecido pelo Windows para TCP ou uma sonda ICMP para o IP observado no tráfego UDP. Quando o Windows não registra uma nova medição de RTT TCP, o gráfico deixa uma lacuna. O IP mostrado pode ser de um jogador, relay ou servidor. O menu **Rede** mostra o destino, o método e o motivo de indisponibilidade. [RTT do TCP no Windows](https://learn.microsoft.com/en-us/windows/win32/api/tcpestats/ns-tcpestats-tcp_estats_path_rod_v0) · [Sondagem ICMP](https://learn.microsoft.com/en-us/windows/win32/api/icmpapi/)
- **Ping personalizado.** Em **Sensores → Rede → Ping personalizado → Editar endereços…**, adicione até quatro destinos IPv4, IPv6 ou nomes de host, um por linha. O gráfico mostra uma curva por destino. Cada destino ativo recebe até cinco sondagens ICMP por segundo em 200 ms ou dez em 100 ms. O ARGOS aguarda o fim da sondagem anterior antes de iniciar a próxima para o mesmo destino. Destinos sem resposta deixam lacunas. Se a renovação do DNS falhar, as sondagens daquele nome ficam suspensas até uma nova resolução bem-sucedida.
- **Jitter e perda de respostas.** O painel considera as últimas 30 tentativas ICMP. O jitter mede a variação absoluta média entre respostas consecutivas. A perda considera expirações e exclui erros locais e de DNS. O resultado descreve as sondagens ICMP. O RTT de TCP não fornece essa taxa.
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

Com a variável `$argos` definida como no exemplo de [compilação](#compilar-do-código-fonte), execute a sonda no mesmo terminal. Sem argumentos, o executável lista o inventário do sistema e consulta todas as GPUs NVIDIA e Radeon encontradas. Use `--gpu 0` ou `--gpu nvidia:0` para selecionar a primeira NVIDIA e `--gpu amd:0` para selecionar a primeira Radeon. Os mesmos índices funcionam com `gui` e `watch`.

```powershell
& $argos
& $argos --gpu 0 --samples 5 --interval-ms 1000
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

O modo `watch` acompanha CPU, RAM e sensores de GPU no terminal. Cada grupo começa em 1 s e pode ter seu próprio intervalo. Para acompanhar várias GPUs, repita `--gpu`, por exemplo `watch --gpu 0 --gpu amd:0`. O histórico retém até 5 minutos por grupo. A saída usa o tempo decorrido desde o início da coleta. Pressione `Ctrl+C` ou use `--duration-secs` para encerrar e ver o resumo.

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
