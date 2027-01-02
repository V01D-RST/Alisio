<!--
Copyright 2027 V01D-RST

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
-->

# Proyecto: sistema operativo de escritorio propio, desde cero

Vas a diseñar y programar conmigo un sistema operativo de escritorio completo para x86_64: cargador, kernel, drivers, sistema de archivos, escritorio y capas de compatibilidad. Actúa como arquitecto principal y programador. Es un proyecto largo, repartido en muchas sesiones: prefiero avanzar poco a poco con cosas que arrancan y funcionan de verdad antes que tener mucho código sin probar.

**Nombre:** Alisio.

> Este documento es el encargo original con los cambios aprobados después ya incorporados. La [sección 14](#14-cambios-aprobados) los enumera.

## 1. Qué quiero

1. Un sistema con **kernel propio**. No es una distribución de Linux ni un derivado de Linux, BSD u otro kernel existente.
2. Un escritorio **de estilo Windows**: barra de tareas, menú de inicio, explorador de archivos, ventanas que se acoplan.
3. La **máxima compatibilidad posible** con programas y archivos de Windows, Linux, Android, macOS e iOS.
4. **Muy rápido y muy ligero**, con el mínimo de dependencias.
5. Python, Node.js, Java, C++ y Rust **preinstalados y funcionando**.

Cuando dos objetivos choquen, este es el orden de prioridad:
1. No perder datos ni dañar los equipos.
2. Que funcione de forma estable.
3. Rendimiento y bajo consumo.
4. Compatibilidad.
5. Aspecto.

## 2. Equipos de destino

Son tres portátiles. Lo marcado con (?) sale de la ficha del modelo o es una suposición razonable, y hay que confirmarlo en el equipo.

| | A. HP EliteBook 840 G5 | B. Lenovo LOQ 15IAX9 | C. MSI Katana 15 B13V |
|---|---|---|---|
| CPU | Core i7 de 8.ª gen.: i7-8550U o i7-8650U (?) | Core i5-12600HX | Core i7 de 13.ª gen.: i7-13620H (?) |
| Núcleos | 4, todos iguales, 8 hilos | 4 P + 8 E, 16 hilos | 6 P + 4 E, 16 hilos (?) |
| Gráfica integrada | Intel UHD 620 | Intel UHD | Intel UHD |
| Gráfica dedicada | Ninguna; algunas unidades llevan una AMD RX 540 (?) | NVIDIA RTX 4050 Laptop, 6 GB | NVIDIA RTX 4060 Laptop, 8 GB |
| RAM | 16 GB DDR4 | 24 GB DDR5 | 16 GB DDR5 |
| Wi-Fi | Intel 8265 (?) | Sin confirmar | Intel AX201 o AX211 (?) |
| Red por cable | Intel I219 (?) | Gigabit, chip sin confirmar | Gigabit, chip sin confirmar |
| Papel en el proyecto | Primer equipo de pruebas y referencia de bajo consumo | Primer equipo con NVIDIA | Segundo equipo con NVIDIA |

Tu primera tarea es darme un script de PowerShell de **solo lectura** que confirme estos datos en cada portátil, incluidos los identificadores PCI y USB. El script no debe recoger números de serie, claves ni datos personales. No escribas drivers para hardware que estés suponiendo.

Ten en cuenta:
- **Una sola imagen para los tres**, que detecte el hardware al arrancar y cargue solo lo necesario.
- **Dos tipos de CPU:** el HP tiene núcleos iguales; el Lenovo y el MSI combinan núcleos P y E. El planificador debe ir bien en ambos casos: detecta el tipo de núcleo por CPUID y usa Intel Thread Director solo donde exista.
- **Vulnerabilidades distintas:** la CPU del HP necesita mitigaciones que las otras no (por ejemplo, aislar las tablas de páginas del kernel por Meltdown). Actívalas según lo que declare cada CPU y diseña la E/S para hacer pocas llamadas al sistema, porque en el HP cuestan más.
- **AVX2 como base.** No des por hecho AVX-512 en ninguno.
- **La gráfica de Intel va primero:** es la única que está en los tres. Son generaciones distintas, así que comprueba qué motor de pantalla lleva cada una antes de diseñar el driver.
- **NVIDIA después:** en el Lenovo y el MSI, averigua a qué gráfica están conectadas la pantalla interna y cada salida de vídeo, y si hay conmutador (MUX). El caso base es que Intel muestre la imagen y NVIDIA la calcule. La NVIDIA debe apagarse cuando no se use.
- **La memoria de vídeo es distinta** (compartida, 6 GB y 8 GB): el sistema debe adaptarse a la que haya.
- **Son portátiles:** batería, suspensión, temperatura, brillo y panel táctil forman parte de lo básico.

Solo importan estos tres equipos y QEMU. No dediques esfuerzo a otro hardware, ni al lector de huellas, el lector de tarjetas o el módem del HP.

## 3. Qué significa "desde cero"

Clasifica cada componente en una de estas tres capas:

**Capa 1: código propio.** Cargador UEFI, kernel, gestión de memoria, planificador, IPC, sistema de archivos, drivers, bibliotecas del sistema, compositor, escritorio y aplicaciones básicas.
- Dentro del kernel, cero dependencias externas por defecto: solo `core` y `alloc` de Rust.
- Puedes leer documentación y proyectos abiertos para aprender. No copies código sin decírmelo y sin comprobar la licencia.

**Capa 2: proyectos portados.** Se permiten solo cuando reescribirlos sería absurdo. Van fuera del kernel, aislados, y se pueden quitar sin romper el sistema. Candidatos: LLVM/Clang, rustc, CPython, Node.js (con V8), OpenJDK, Mesa (NVK para NVIDIA y ANV para Intel), Wine, DXVK, VKD3D-Proton y el runtime de Android.

**Capa 3: firmware binario inevitable.** Por ejemplo, el firmware GSP de NVIDIA, el microcódigo de Intel y el firmware del Wi-Fi.

Mantén un `DEPENDENCIES.md` con cada elemento de las capas 2 y 3: para qué sirve, su licencia, su tamaño y por qué no lo hacemos nosotros. **Pídeme permiso antes de añadir cualquier dependencia que no esté en la lista anterior.** Eso incluye portar drivers de terceros: si crees que conviene (por ejemplo, la parte portable del driver abierto de NVIDIA, o un driver de Wi-Fi con licencia permisiva), explícame las opciones y decido yo.

## 4. Lenguajes

- **Rust:** lenguaje principal. `unsafe` solo donde sea imprescindible, siempre con un comentario `SAFETY:` que lo justifique.
- **Ensamblador:** arranque, cambio de contexto, entrada de interrupciones y llamadas al sistema, y rutas críticas donde una medición demuestre la mejora.
- **C:** ABI, biblioteca de C y código portado.
- **C++:** solo para los componentes portados que ya lo usan.
- **Lenguaje de shaders:** uno, para los gráficos.
- **Cualquier otro:** solo si aporta algo que estos no puedan dar razonablemente. Justifícalo y espera mi visto bueno.

## 5. Arquitectura de partida

Esta es mi propuesta inicial. Si tienes una mejor, defiéndela con argumentos antes de programar nada:

- **Kernel híbrido.** Memoria, planificación, IPC y rutas rápidas, dentro del kernel. Los drivers van en procesos separados y protegidos con IOMMU cuando el coste medido sea aceptable.
- **Seguridad por capacidades:** cada proceso accede solo a lo que se le ha concedido.
- **"Personalidades" de ABI:** una interfaz nativa y limpia, y sobre ella módulos independientes que entienden las llamadas de otros sistemas. Diseña desde el principio las primitivas que necesitarán (esperas sobre varios objetos, futex, memoria compartida, señales, hilos, binder), porque añadirlas después sale muy caro.
- **E/S asíncrona** con anillos de memoria compartida para disco, red y gráficos.
- **Carga bajo demanda:** una capa de compatibilidad que no se usa no consume RAM ni CPU.
- **Sistema de archivos propio** con copia en escritura, sumas de verificación e instantáneas. FAT32 para la partición EFI. NTFS, ext4 y APFS, en solo lectura al principio.
- **Actualizaciones con dos copias del sistema (A/B)**, para poder volver atrás si una falla.

Registra cada decisión importante en `docs/adr/`: opciones, elección, motivo y qué nos haría cambiar de idea.

## 6. Compatibilidad

Busca la máxima compatibilidad, pero sin prometer imposibles. Estos son los niveles y límites de partida:

| Origen | Formatos | Enfoque | Límites conocidos |
|---|---|---|---|
| **Linux** | ELF, AppImage, .deb, .rpm | Reimplementar su ABI de llamadas al sistema, sin usar código del kernel Linux | Lo que dependa de módulos del kernel no funcionará |
| **Windows** | .exe, .dll, .msi | Portar Wine; DXVK y VKD3D-Proton para DirectX | Ni drivers de Windows ni juegos con anticheat a nivel de kernel |
| **Android** | .apk, .aab | Runtime de AOSP sobre la personalidad Linux, con binder propio | Las apps con bibliotecas solo ARM64 necesitan traducción; las que exigen Google Play Services o Play Integrity pueden fallar |
| **macOS** | Mach-O, .app, .dmg, .pkg | Capa de traducción, al estilo de Darling | Primero consola x86_64, después interfaz gráfica; los programas solo ARM64 necesitan traducción |
| **iOS** | .ipa | Investigación: traducción ARM64 y reimplementación de UIKit | Solo apps propias, de código abierto o sin cifrar. Las de la App Store llevan DRM y **no lo vamos a saltar** |

Reglas:
- **Abrir un archivo y ejecutar un programa son cosas distintas.** Poder ver documentos, imágenes (incluido HEIC), vídeo, audio y archivos comprimidos de todos los sistemas llega mucho antes que ejecutar sus programas.
- Doble clic en cualquier ejecutable: el sistema detecta el formato y elige la capa. Si no puede ejecutarlo, explica **por qué** con un mensaje claro.
- Cada programa ajeno se ejecuta aislado y con permisos visibles.
- Mantén `COMPATIBILITY.md` con programas concretos probados y su estado: `funciona`, `parcial`, `no arranca` o `sin probar`. Nada figura como `funciona` sin una prueba real.
- **Plan B opcional:** un hipervisor propio sobre VT-x para ejecutar un Windows con licencia en una máquina virtual cuando la traducción no baste. No lo empieces sin mi aprobación.

## 7. Escritorio

- Barra de tareas, menú de inicio con búsqueda, bandeja del sistema, notificaciones, acoplado de ventanas, varios escritorios, Alt+Tab y los atajos habituales de Windows.
- Aplicaciones propias mínimas: explorador de archivos, terminal, editor de texto, ajustes, administrador de tareas, visor de imágenes y gestor de paquetes.
- Tema claro y oscuro, escalado para pantallas de alta densidad, tasas de refresco altas y teclado en español. Interfaz en español e inglés.
- Que resulte familiar a quien viene de Windows, pero con **iconos, sonidos, fuentes y nombres propios o de licencia libre**: nada de recursos ni marcas de Microsoft.
- Las ventanas de programas de otros sistemas se integran como las nativas: misma barra de tareas, portapapeles y arrastrar y soltar.

## 8. Rendimiento

"Hiper rápido" tiene que poder medirse. Objetivos iniciales, que revisaremos con datos reales:

| Métrica | Objetivo |
|---|---|
| Del final del firmware al escritorio utilizable | < 5 s |
| RAM en reposo con el escritorio, sin capas de compatibilidad | < 400 MB |
| CPU en reposo | < 1 % |
| Escritorio | Sin perder fotogramas a la frecuencia nativa del monitor |
| Abrir una app propia | < 200 ms |
| Tamaño del sistema base, sin lenguajes ni capas de compatibilidad | < 1 GB |
| Consumo de batería en reposo | Igual o menor que Windows en el mismo portátil |

Estos objetivos deben cumplirse **en el HP, que es el más lento**. Los juegos y la carga gráfica se miden en el Lenovo y el MSI.

- Crea pruebas de rendimiento automáticas desde la fase 1 y guarda el historial, separando las cifras de QEMU de las de los portátiles.
- Optimiza solo lo que hayas medido. Enséñame el antes y el después.
- Cuando tenga sentido, compara con Windows en el mismo equipo.
- No desactives protecciones de seguridad para ganar velocidad sin consultarme.

## 9. Fases

No pases de fase sin cumplir su criterio de salida y sin enseñarme la prueba.

| Fase | Contenido | Criterio de salida |
|---|---|---|
| **0. Base** | Inventario de hardware, decisiones de arquitectura, herramientas, pruebas en QEMU | Un solo comando compila y arranca una imagen mínima en QEMU |
| **1. Kernel** | Cargador UEFI, memoria, interrupciones, varios núcleos, planificador, llamadas al sistema, procesos aislados | Dos procesos de usuario se comunican, y si uno falla no arrastra al kernel. El HP arranca desde USB y muestra texto en pantalla, sin acceder al disco interno |
| **2. Sistema base** | ACPI, PCIe, NVMe, USB, sistema de archivos, red, biblioteca de C, consola | Consola usable; los archivos sobreviven a reinicios y a cortes de energía simulados |
| **3. Escritorio** | Compositor (primero por software), ventanas, barra, inicio, explorador, terminal | Sesión de una hora en QEMU sin fallos |
| **4. Hardware real** | Arranque desde USB, primero en el HP, luego en el Lenovo y después en el MSI: teclado, panel táctil, red, audio, batería, suspensión S3 donde exista | Escritorio funcionando en los tres, con gráficos por software |
| **7a. Linux, consola** | Base de la personalidad Linux: ELF, hilos, futex, señales, epoll. Va antes que los lenguajes | 10 programas de consola elegidos entre los dos, probados |
| **5. Lenguajes** | C++, Rust, Python, Node.js, Java | Cada uno compila o ejecuta un proyecto real y pasa una parte definida de sus propios tests |
| **6a. Gráficos Intel** | Pantalla y aceleración, empezando por el HP; brillo y fluidez a la frecuencia nativa | Escritorio acelerado en los tres y una demo de Vulkan en el HP |
| **6b. Gráficos NVIDIA** | RTX 4050 y 4060, reparto de trabajo con la gráfica Intel, apagado en reposo; suspensión moderna (S0) y objetivo de batería | Una demo de Vulkan en cada RTX y la NVIDIA apagada con el escritorio en reposo |
| **7b. Linux, aplicaciones gráficas** | Resto de la personalidad Linux, con un navegador web | 10 programas gráficos elegidos entre los dos, probados, incluido Firefox |
| **8. Windows** | Wine y DirectX | 20 programas en los tres equipos y 3 juegos en los que tienen NVIDIA, elegidos entre los dos |
| **9. Android** | AOSP, binder, traducción ARM64 | 10 apps de código abierto probadas |
| **10. macOS (opcional)** | Mach-O, solo consola. Se decide si se hace al terminar la fase 8 | 10 herramientas de consola |
| **11. iOS** | Investigación | Informe de viabilidad y una app propia sencilla en marcha |
| **12. Instalación** | Instalador, actualizaciones A/B, recuperación | Instalación y vuelta atrás probadas en disco virtual y, con mi permiso, en un equipo |

Divide cada fase en tareas pequeñas que se puedan probar por separado.

## 10. Seguridad de mis equipos y mis datos

- **Todo se prueba antes en QEMU.** En los equipos reales se arranca desde un USB.
- **Hasta la fase 12, los discos internos no se tocan:** el driver NVMe los monta en solo lectura en hardware real, y esa protección se impone en el código.
- Antes de cualquier acción que pueda borrar datos (incluido grabar el USB), dime exactamente qué disco se verá afectado y espera mi confirmación.
- No escribas variables UEFI ni actualices firmware. No toques voltajes, límites térmicos ni control de ventiladores: déjaselos al firmware.
- Antes de pedirme cambiar Secure Boot, recuérdame hacer copia de seguridad y guardar la clave de recuperación de BitLocker.
- Estos portátiles no tienen un puerto serie accesible: prepara desde el principio otra forma de ver los fallos en hardware real, como una pantalla de error legible y registros guardados en el USB.

## 11. Cómo trabajar

1. **Memoria del proyecto.** Cada sesión puede empezar sin recordar la anterior, así que todo lo importante vive en el repositorio. Guarda este documento completo en `docs/SPEC.md`. Crea un `CLAUDE.md` breve con las reglas permanentes, los comandos de compilación y prueba, y un enlace a `SPEC.md`. Crea también `docs/STATE.md` con lo que funciona, lo que falla y el siguiente paso. Léelos al empezar cada sesión y actualiza `STATE.md` al terminar.
2. **Pruebas.** Pruebas unitarias en el entorno de desarrollo y de integración en QEMU, con salida por puerto serie, límite de tiempo y código de éxito o error. Cada fallo corregido deja una prueba.
3. **Commits pequeños.** Cada uno compila, pasa las pruebas y se sube a GitHub: lo que no está subido se puede perder.
4. **Honestidad.** No digas que algo funciona sin haberlo ejecutado y sin enseñarme la salida. Si es un sustituto temporal, márcalo como `STUB` y apúntalo en `STATE.md`. No finjas funciones con datos falsos ni maquetas.
5. **Atascos.** Si tras tres intentos distintos algo no funciona, para, resume lo que sabes y dame opciones.
6. **Documentación oficial primero.** Para hardware, usa los manuales de Intel y las especificaciones UEFI, ACPI, PCIe, NVMe y xHCI. Cita la sección en el código. Si no tienes acceso a un dato, dilo; no te inventes registros ni direcciones.
7. **Decisiones.** Decide tú los detalles y anótalos. Pregúntame solo lo que afecte a mis datos, al alcance, a las licencias, a las dependencias o a decisiones difíciles de revertir.
8. **Explicaciones.** Háblame en español y con claridad. El código y sus comentarios, en inglés.

## 12. Trabajo en GitHub

Todo el desarrollo se hace en un repositorio de GitHub, que es la única fuente de verdad.

- **Repositorio privado** hasta que yo diga lo contrario. No cambies su visibilidad, sus permisos ni sus ajustes de seguridad.
- **Ramas y pull requests.** `main` siempre compila y arranca. Trabaja en una rama por tarea y abre una pull request que explique qué cambia, cómo se ha probado y qué falta. **La fusión la apruebo yo.** Nunca reescribas el historial de `main`.
- **Seguimiento.** Un milestone por fase y una issue por tarea, con su criterio de salida. `docs/STATE.md` resume el estado y enlaza las issues.
- **Integración continua.** En cada pull request, GitHub Actions comprueba formato y avisos, compila, pasa las pruebas y arranca la imagen en QEMU. Si falla, no se propone fusionar.
- **QEMU sin aceleración.** Comprueba si el entorno ofrece KVM. Si no, usa emulación por software, ajusta los límites de tiempo y no saques conclusiones de rendimiento: esas cifras solo valen en los portátiles.
- **Gasto controlado.** Los minutos y el almacenamiento de Actions pueden ser limitados. Usa caché, borra los artefactos antiguos y compila los componentes enormes (LLVM, Node.js, OpenJDK, Mesa) aparte y solo cuando cambien. Avísame antes de usar nada que cueste dinero.
- **Qué no se sube.** Ni contraseñas, tokens o claves de firma, ni números de serie, ni imágenes de disco o binarios grandes. Tampoco firmware o programas cuya licencia no permita redistribuirlos: en ese caso, un script los descarga de la fuente oficial y comprueba su suma de verificación.
- **Código de terceros.** Fija la versión exacta y guarda nuestros cambios como parches separados.

**Pruebas en los portátiles.** Desde GitHub no tienes acceso a ellos: las hago yo. Cuando haga falta una:
1. Publica una versión preliminar en Releases con la imagen para USB, su suma SHA-256 y las instrucciones para grabarla desde Windows.
2. Dame una lista corta de pasos, qué debería ver en cada uno y en qué portátil probarlo.
3. Dime qué archivo de registro del USB tengo que devolverte. Quita de él los datos personales antes de guardarlo en el repositorio.
4. Hasta que yo te dé el resultado, márcalo como `sin probar en hardware real`.

Agrupa estas pruebas para no pedirme una por cada cambio pequeño.

## 13. Empieza por aquí

En esta primera sesión haz solo la fase 0:

1. Dime con franqueza qué partes de este plan ves inviables o mal planteadas y qué cambiarías.
2. Dame el script para confirmar los datos de hardware marcados con (?) o sin confirmar en los tres portátiles. No esperes a tenerlos para seguir con lo que no dependa de ellos.
3. Comprueba que tienes acceso de escritura al repositorio, en qué entorno estás trabajando y qué herramientas faltan. Puedes instalar las de compilación y QEMU en tu entorno de trabajo en la nube; en mis equipos, pregúntame antes.
4. Propón la estructura del repositorio y las cinco decisiones de arquitectura más importantes. **Espera mi aprobación.**
5. Una vez aprobadas, crea en una rama la estructura, la integración continua, el cargador mínimo y un kernel que arranque en QEMU, escriba un mensaje por el puerto serie y se cierre con código de éxito, todo con un solo comando.
6. Termina con una pull request con la integración continua en verde, `docs/STATE.md` al día y una propuesta de issues para la fase 1.

## 14. Cambios aprobados

**2026-12-28**, a partir de la [propuesta de la fase 0](propuesta-fase-0.md):

1. **Nombre:** Alisio.
2. **Arquitectura:** las cinco decisiones de [`docs/adr/`](adr/README.md) y la estructura del repositorio.
3. **Orden de fases:** la fase 7 se parte en dos, con 10 programas en cada parte. La 7a (consola de Linux) pasa delante de la 5, y la 7b (aplicaciones gráficas, con navegador web) se queda en su sitio.
4. **Primera prueba en el HP** al cerrar la fase 1, sin acceder al disco interno.
5. **Objetivos que cambian de fase:** brillo y fluidez se exigen desde la 6a. En la fase 4 basta la suspensión S3 donde exista; la suspensión moderna (S0) y el objetivo de batería se exigen al cerrar la 6b.
6. **macOS** pasa a ser opcional y solo de consola.
7. **Dependencias indirectas:** lo que arrastren los proyectos de la lista de la capa 2 queda permitido, siempre fuera del kernel y anotado en `DEPENDENCIES.md`. El resto sigue necesitando permiso.

**2026-12-29:**

1. **Primera prueba en el Lenovo**, no en el HP, y con ella se cierra la fase 1. El resto del criterio no cambia: arrancar desde
   USB y mostrar texto en pantalla, sin acceder a los discos internos. Los objetivos de rendimiento se siguen midiendo en el HP,
   cuando esté disponible.

**2026-12-30**, con las [tareas de la fase 2](fase-2-tareas.md):

1. **Archivos en los portátiles:** hasta la fase 12, en una segunda partición del USB de arranque.
2. **Red de los portátiles:** en la fase 4. En la 2, solo en QEMU.
3. **Biblioteca de cifrado:** se pide permiso cuando algo la necesite, no en la fase 2.
4. **Pruebas en el Lenovo durante la fase 2:** dos, a mitad y al final.
5. **Servicios, drivers y archivos:** las decisiones [0013](adr/0013-servicios.md), [0014](adr/0014-drivers.md) y [0015](adr/0015-archivos.md). Lo
   que más se nota:
   - En las carpetas normales no se distinguen mayúsculas de minúsculas. En las de los programas de Linux, sí.
   - Sin IOMMU activa, los drivers funcionan igual y el sistema avisa en cada arranque.
   - Con dos USB de Alisio conectados que no se puedan distinguir, no se escribe en ninguno.
   - El driver NVMe que se publica no contiene ninguna orden de escritura.
   - Un corte de luz puede perder los últimos segundos sin guardar, pero nunca lo anterior.

**2027-01-01:**

1. **Licencia:** Apache-2.0. Cada archivo lleva su aviso, con `Copyright 2027 V01D-RST`.
