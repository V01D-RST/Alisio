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

# Propuesta de la fase 0

Estado: **aprobada el 2026-12-28**. Se conserva como registro de los motivos. Lo vigente está en
[`SPEC.md`](SPEC.md) y en [`adr/`](adr/README.md).

Lo marcado con † es conocimiento general sin contrastar. Se verificará antes de programar nada que dependa de
ello.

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
- Hay tres motores de pantalla distintos si las CPU son las previstas: versión 9 en el HP, 12 en el Lenovo
  (familia de chips de sobremesa) y 13 en el MSI ([fuente](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/display/intel_display_device.c.html)).
  El driver de Intel serán en la práctica tres variantes.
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
| GitHub Actions | El plan gratuito incluye 2.000 min/mes y 500 MB de artefactos ([fuente](https://docs.github.com/en/billing/concepts/product-billing/github-actions)). No sé qué plan tienes. Sus máquinas Linux [ofrecen KVM](https://github.blog/changelog/2024-04-02-github-actions-hardware-accelerated-android-virtualization-now-available/) |

**Límite importante:** la emulación de este QEMU no ofrece PCID, INVPCID, x2APIC ni temporizador
TSC-deadline, y tampoco núcleos P/E. Esas rutas solo se podrán probar en los portátiles o en una máquina
con KVM. Por eso cada una tendrá una alternativa probada en QEMU, y las optimizaciones se activarán solo
donde la CPU las declare.

## 3 y 4. Estructura y decisiones

La estructura está en el [`README`](../README.md) y las cinco decisiones, en [`docs/adr/`](adr/README.md).

## 5. Nombre

| Nombre | Por qué |
|---|---|
| **Alisio** (mi preferido) | Viento ligero y constante. Corto y fácil de decir en español e inglés |
| **Vencejo** | Ave muy rápida que casi no toca tierra |
| **Brío** | Energía y agilidad. El más corto, aunque pierde la tilde en inglés |

Una búsqueda rápida no encontró sistemas operativos con estos nombres. No es una comprobación de marcas.
**SIOS**, el nombre del repositorio, es marca de [SIOS Technology Corp.](https://us.sios.com/what-we-do/),
otra empresa de software: vale como nombre interno, no para publicar.

## 6. Respuesta

Aprobado todo, con el nombre Alisio y las dependencias indirectas permitidas.
