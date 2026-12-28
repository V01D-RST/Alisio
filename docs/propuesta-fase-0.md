# Propuesta de la fase 0

Estado: **pendiente de aprobación**. Nada de lo descrito aquí está programado, salvo el script de
inventario (`tools/hwinfo`). Cuando se apruebe, cada decisión pasará a su propio ADR en `docs/adr/`.

Lo marcado con † es conocimiento general que no he podido contrastar en esta sesión, porque la red del
entorno bloquea la fuente. Se verificará antes de programar nada que dependa de ello.

## 1. Lo que veo inviable o mal planteado

### Alcance

El plan es coherente como dirección, pero no como lista de entregables con el mismo grado de certeza.
Cada una de estas fases, por sí sola, puede costar más que las fases 0 a 3 juntas: NVIDIA (6b),
Windows (8), Android (9) y macOS (10).

| Fases | Mi expectativa |
|---|---|
| 0 a 3 | Alcanzables |
| 4 y 6a | Alcanzables con mucho trabajo; el riesgo está en Wi-Fi, suspensión y audio |
| 7 | Alcanzable para consola y muchas aplicaciones gráficas; es la que más valor da |
| 5 | Alcanzable si va detrás de la base Linux (ver más abajo) |
| 6b y 8 | Inciertas; dependen de que 6a y 7 salgan muy bien |
| 9 y 10 | Muy inciertas; conviene decidir si se hacen al terminar la 8 |
| 11 | Solo el informe es realista |

**Propongo una meta intermedia:** el HP arranca desde USB, con escritorio propio, red por cable,
programas de consola de Linux y Python, Node.js, Java, C++ y Rust. Es un sistema que ya sirve.

### Orden de las fases

1. **Base de la personalidad Linux antes que los lenguajes.** Con el orden actual habría que portar uno a
   uno LLVM, rustc, CPython, V8 y OpenJDK a un sistema que no conocen, y mantener esos parches siempre.
   Si primero entendemos la ABI de Linux, se ejecutan sus versiones normales de Linux, y también las de
   Mesa y Wine. Cambio: partir la fase 7 en **7a (consola: ELF, hilos, futex, señales, epoll)**, que
   pasa delante de la 5, y **7b (aplicaciones gráficas)**, que se queda en su sitio.
2. **Hardware real mucho antes.** Llegar a la fase 4 sin haber arrancado nunca en un portátil acumula
   sorpresas. Cambio: una prueba breve al cerrar la fase 1, en la que el HP arranca desde USB y muestra
   texto en pantalla. No accede al disco interno.

### Objetivos que chocan con otras partes del plan

| Punto | Problema | Cambio propuesto |
|---|---|---|
| Fluidez y brillo en la fase 4 | Con la imagen que deja el firmware no hay sincronización vertical, cambio de modo ni monitores conectados en caliente, y el brillo suele depender del driver de Intel† | Exigir ambos desde la fase 6a |
| Suspensión en la fase 4 | Si el portátil no ofrece S3, la suspensión moderna (S0) exige que todos los dispositivos entren en bajo consumo, incluida la NVIDIA | Fase 4: S3 donde exista. Resto, al cerrar 6b. El script lo aclara |
| Batería igual o mejor que Windows | Depende de lo anterior y de la gráfica | Medir desde la fase 4 y exigir al cerrar 6b |
| Leer NTFS | Si el disco usa BitLocker, el driver NTFS verá datos cifrados | El script dice si está activo. Leer BitLocker sería una tarea aparte |
| "No escribir variables UEFI" | Instalar en la fase 12 requiere una entrada de arranque | Mantener la prohibición y pedirte una excepción expresa en la fase 12 |
| Android, .aab | Es un formato de publicación: no se instala, hay que convertirlo antes a .apk | Tratarlo como conversión, no como ejecución |
| Android y macOS solo ARM64 | El traductor abierto de AOSP (Berberis) es oficialmente de RISC-V a x86_64 ([fuente](https://android.googlesource.com/platform/frameworks/libs/binary_translation/+show/ba2ffe80/README.md)). Habría que escribir uno para ARM64 o añadir una dependencia | Decidirlo al llegar a la fase 9 |
| macOS x86_64 | macOS 27 es la última versión con Rosetta completo y macOS 28 dejará de ejecutar aplicaciones Intel ([Apple](https://developer.apple.com/news/?id=w5ngl9k2), [MacRumors](https://www.macrumors.com/2026/06/10/macos-golden-gate-last-to-support-intel-apps/)). El catálogo x86_64 se irá quedando viejo | Fase 10 opcional y solo de consola |

### Lo que falta en el plan

- **Navegador web.** No aparece y sin él un escritorio no es utilizable a diario. La vía razonable es
  Firefox para Linux; lo pondría entre los 20 programas de la fase 7b.
- **Criptografía, TLS y certificados.** Hacer la nuestra pondría en riesgo tus datos. Te pediré permiso
  para una biblioteca auditada en la fase 2.
- **Códecs** (HEIC, H.264, HEVC, AAC): no están en la lista permitida y varios tienen patentes. Te daré
  opciones cuando toque.
- **Intérprete ACPI (AML).** Batería, panel táctil, brillo y apagado de la NVIDIA dependen de él. Es
  trabajo grande y poco visible. Mi preferencia es escribirlo nosotros, fuera del kernel, y contrastarlo
  con ACPICA solo en las pruebas.
- **Intel VMD.** Muchos portátiles de 12.ª y 13.ª generación esconden el NVMe detrás de este controlador.
  El script lo detecta. **No cambies ese ajuste en la BIOS**: Windows podría dejar de arrancar.
- **Secure Boot** estará activo, probablemente, en los tres. Antes de la primera prueba te daré los pasos,
  empezando por la copia de seguridad y la clave de BitLocker.

### Datos de los equipos

- No he encontrado el i5-12600HX en la ficha de Lenovo del LOQ 15IAX9. La del modelo hermano
  [15IAX9E](https://psref.lenovo.com/syspool/Sys/PDF/datasheet/LOQ_15IAX9E_Datasheet_EN.pdf) lista
  i5-12450HX e i7-12650HX. El script lo confirmará.
- Espero tres motores de pantalla distintos†: Gen9 en el HP, versión 12 en el Lenovo (familia de chips de
  sobremesa) y versión 13 en el MSI. El driver de Intel serán en la práctica tres variantes.
- El HP es vulnerable a Downfall, cuya mitigación frena las instrucciones *gather* de AVX2†. AVX2 sigue
  valiendo como base, evitando esas instrucciones.

## 2. Entorno de trabajo comprobado

| Comprobación | Resultado |
|---|---|
| Repositorio | Privado, vacío, con permiso de escritura |
| Máquina | Ubuntu 24.04, 4 CPU, 15 GB de RAM, unos 60 GB libres; se borra al terminar |
| KVM | **No disponible.** QEMU va por emulación: ninguna cifra de velocidad de aquí vale |
| Ya estaba | Rust 1.100.1, clang y lld, nasm, gdb, Python, Node.js, Java |
| Instalado hoy | QEMU 8.2.2, OVMF, mtools, gdisk, shellcheck, iasl y los targets de Rust para UEFI y sin sistema operativo |
| Prueba desechable | Un programa UEFI en Rust arranca en QEMU, escribe por el puerto serie y cierra con código controlado en unos 2 s |
| GitHub Actions | El plan gratuito incluye 2.000 min/mes y 500 MB de artefactos ([fuente](https://docs.github.com/en/billing/concepts/product-billing/github-actions)). No sé qué plan tienes. La primera ejecución dirá si hay KVM |

**Límite importante:** la emulación de este QEMU no ofrece PCID, INVPCID, x2APIC ni temporizador
TSC-deadline, y tampoco núcleos P/E. Esas rutas solo se podrán probar en los portátiles o en una máquina
con KVM. Por eso cada una tendrá una alternativa probada en QEMU, y las optimizaciones se activarán solo
donde la CPU las declare.

## 3. Estructura del repositorio

Cada carpeta se crea cuando entra su primer código, no antes.

```text
CLAUDE.md  README.md  DEPENDENCIES.md  COMPATIBILITY.md
Cargo.toml  rust-toolchain.toml      versión exacta de Rust fijada
xtask/                               compilar, crear imagen y probar: un solo comando
boot/                                cargador UEFI
abi/                                 tipos compartidos: arranque, llamadas al sistema, anillos
kernel/
  core/                              lógica sin hardware, con pruebas en el PC de desarrollo
  arch/x86_64/                       ensamblador, paginación, interrupciones
drivers/                             un proceso por driver
services/                            archivos, red, compositor
libs/                                biblioteca nativa y biblioteca de C
personalities/linux/                 después windows, android...
desktop/                             barra, inicio, explorador, terminal
ports/<proyecto>/                    versión fija, suma de verificación y parches
tests/  bench/                       integración en QEMU; historial de rendimiento
tools/hwinfo/                        script de inventario
docs/  SPEC.md  STATE.md  adr/  hardware/
.github/workflows/
```

## 4. Las cinco decisiones

### D1. Kernel híbrido, con los drivers fuera por defecto

| Opción | A favor | En contra |
|---|---|---|
| Monolítico | Menos coste por operación | Un fallo de un driver tumba todo |
| Micronúcleo puro | Aislamiento máximo | También saca la caché de archivos y la memoria: más coste en el HP |
| **Híbrido (elegida)** | Fallos de drivers contenidos, rutas críticas dentro | Exige disciplina para no ir metiendo cosas en el kernel |

- **Dentro:** memoria, planificador, IPC, permisos, interrupciones, IOMMU y caché de páginas.
- **Fuera:** NVMe, USB, red, audio, gráficos, ACPI y sistemas de archivos.
- Cada driver tiene un solo modo. No habrá versiones "dentro" y "fuera" del mismo driver.
- **Cambiaría de idea si** en el HP un driver externo cuesta más de un 10 % de CPU adicional en una carga
  real. En ese caso entra ese driver, con su ADR.

### D2. La personalidad Linux es la base común de la compatibilidad

| Opción | A favor | En contra |
|---|---|---|
| Portar cada programa a nuestra ABI | Todo nativo | Un puerto enorme por proyecto, para siempre |
| Emular Linux dentro del kernel | Rápido | Mete miles de reglas ajenas en la parte más delicada |
| **Traductor en espacio de usuario, con ayuda del kernel (elegida)** | El kernel sigue limpio y un fallo solo afecta a ese programa | Cada llamada cuesta algo más |

- El kernel ofrece un "modo restringido": el programa Linux corre en él y sus llamadas pasan a nuestro
  traductor dentro del mismo hilo, sin cambiar de proceso. Es la idea de Starnix, de Fuchsia†.
- Python, Node.js, Java, LLVM, Mesa y Wine usan esta base. Las aplicaciones propias usan la ABI nativa.
- **Cambiaría de idea si** el coste medido en el HP es excesivo. Solo las llamadas más frecuentes pasarían
  al kernel.

### D3. Primitivas nativas pensadas para todos los sistemas invitados

| Opción | A favor | En contra |
|---|---|---|
| Estilo POSIX y ampliar después | Conocido | Windows y binder encajan mal: justo lo que quieres evitar |
| **Objetos con permisos, estilo Zircon/NT (elegida)** | Un solo modelo para seguridad, esperas e IPC | Diseño inicial más largo |

- Todo recurso es un objeto con permisos. No hay acceso global a nada.
- **Control por canales** (mensajes cortos que pueden transferir objetos) y **datos por anillos** en memoria
  compartida, para hacer pocas llamadas en el HP.
- Desde la fase 1 se diseñan, aunque se programen después: espera a uno o a todos los objetos de forma
  atómica (Windows), futex (Linux), interrupción de hilos (señales), clonado con copia en escritura
  (`fork`), herencia de prioridad (binder), y memoria y sincronización compartibles con la gráfica.
- **Cambiaría de idea si** el prototipo de la fase 1 no puede expresar alguna de ellas sin rodeos.

### D4. Arranque propio, diagnóstico sin puerto serie y discos protegidos por código

| Opción | A favor | En contra |
|---|---|---|
| Limine u otro cargador existente | Ahorra semanas | Dependencia externa en la pieza más delicada |
| Kernel como ejecutable UEFI único | Simple | Complica las dos copias A/B |
| **Cargador propio y kernel aparte (elegida)** | Control total, A/B natural | Más trabajo inicial |

- Usa la ruta estándar de USB (`\EFI\BOOT\BOOTX64.EFI`) y no escribe variables UEFI.
- **Fallos en los portátiles:** pantalla de error legible y registro en una zona de RAM reservada. Tras un
  reinicio en caliente, el cargador la guarda en el USB antes de seguir. Hay que comprobar en cada equipo
  que el firmware no borra esa memoria; si la borra, queda la pantalla de error con un código QR.
- **Discos internos:** el driver NVMe solo admite una lista cerrada de comandos de lectura. Escribir exige
  a la vez una compilación de pruebas y que el controlador sea el de QEMU. Una prueba automática
  comprueba que en cualquier otro caso se rechaza.
- **Cambiaría de idea si** el firmware de algún portátil no arranca con nuestro cargador tras tres intentos.

### D5. Rust estable, cero dependencias y lógica probada fuera de QEMU

| Opción | A favor | En contra |
|---|---|---|
| Rust nightly | Más funciones para kernels | Se rompe con las actualizaciones |
| **Rust estable, versión fija (elegida)** | Reproducible | Algo más de ensamblador propio |

- Comprobado hoy: la entrada de interrupciones, el asignador de memoria y el cargador UEFI compilan en
  estable. Un target propio para nuestras aplicaciones puede requerir nightly más adelante; te lo diría.
- El kernel no usa registros SSE ni AVX. El resto del sistema se compila para x86-64-v3 (AVX2).
- `xtask` tampoco tiene dependencias externas: genera la imagen, lanza QEMU, limita el tiempo y devuelve
  éxito o error.
- La lógica sin hardware (memoria, planificador, permisos, sistema de archivos) se prueba en el PC de
  desarrollo con fallos simulados. QEMU queda para la integración.
- **Cambiaría de idea si** hacen falta más de unos pocos rodeos por falta de una función de nightly.

**Queda para más adelante:** la interfaz de la gráfica. Mi intención es que nuestros drivers ofrezcan la
misma interfaz que esperan NVK y ANV en Linux, para usar Mesa casi sin parches. NVK pide las interfaces de
Linux 6.6 o posterior ([fuente](https://docs.mesa3d.org/drivers/nvk.html)). Se decide antes de la fase 6a.

## 5. Nombre

| Nombre | Por qué |
|---|---|
| **Alisio** (mi preferido) | Viento ligero y constante. Corto y fácil de decir en español e inglés |
| **Vencejo** | Ave muy rápida que casi no toca tierra |
| **Brío** | Energía y agilidad. El más corto, aunque pierde la tilde en inglés |

Una búsqueda rápida no encontró sistemas operativos con estos nombres. No es una comprobación de marcas.
**SIOS**, el nombre del repositorio, es marca de [SIOS Technology Corp.](https://us.sios.com/what-we-do/),
otra empresa de software: vale como nombre interno, no para publicar.

## 6. Lo que necesito de ti

1. ¿Apruebas las decisiones D1 a D5 y la estructura del repositorio?
2. ¿Apruebas los dos cambios de orden: base Linux (7a) antes de los lenguajes y primera prueba en el HP al
   cerrar la fase 1?
3. **Dependencias indirectas.** Los proyectos de la capa 2 arrastran otros: Node.js usa OpenSSL e ICU, y
   casi todos necesitan la biblioteca de C de Linux (glibc o musl). ¿Los damos por permitidos cuando
   vengan con un proyecto de tu lista, siempre fuera del kernel y anotados en `DEPENDENCIES.md`?
4. ¿Qué nombre eliges?
