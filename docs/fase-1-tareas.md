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

# Fase 1: tareas propuestas

Estado: **aprobada el 2026-12-28**. Cada fila es una issue del milestone
["Fase 1"](https://github.com/V01D-RST/Alisio/milestone/1); la tarea 1 es la issue #2, la 2 es la #3, y así sucesivamente.

**Criterio de salida de la fase:** dos procesos de usuario se comunican y, si uno falla, no arrastra al kernel. El
Lenovo arranca desde USB y muestra texto en pantalla, sin acceder a los discos internos. (Era el HP hasta el 2026-12-29.)

Todas incluyen sus pruebas y se comprueban con `cargo xtask check`.

## A. Ver los fallos

| N.º | Tarea | Hecha cuando | Depende de |
|---|---|---|---|
| 1 | Tablas GDT, TSS e IDT, y excepciones de CPU | Los escenarios de protección terminan en un informe con la causa y la dirección, no en un reinicio | |
| 2 | Texto en pantalla y pantalla de error | Una captura de QEMU muestra el registro y un fallo legible, sin usar el puerto serie | 1 |
| 3 | Registro de fallos en el USB | Tras un fallo y un reinicio en caliente en QEMU, el archivo aparece en el USB. Solo escribe en su propia partición | 2 |

## B. Memoria

| N.º | Tarea | Hecha cuando | Depende de |
|---|---|---|---|
| 4 | Asignador de páginas físicas | Pruebas con mapas de memoria reales y aleatorios: ni solapa ni pierde páginas | 1 |
| 5 | Memoria virtual del kernel | El kernel usa sus propias tablas y suelta la página del cargador | 4 |
| 6 | Montón del kernel | `alloc` funciona; agotar la memoria devuelve un error y no bloquea | 5 |

## C. CPU y tiempo

| N.º | Tarea | Hecha cuando | Depende de |
|---|---|---|---|
| 7 | Detección de CPU y mitigaciones | Informe de funciones, tipo de núcleo y vulnerabilidades declaradas, con pruebas para las tres CPU | 1 |
| 8 | Tablas ACPI estáticas, APIC y temporizador | Un temporizador de 1 ms cuenta bien, con y sin TSC-deadline | 5 |
| 9 | Varios núcleos | Los 4 núcleos de QEMU arrancan y ejecutan trabajo; probado también con 1 y con 8 | 6, 8 |
| 10 | Hilos y planificador | Reparto justo entre hilos en varios núcleos durante 1 minuto sin bloqueos; distingue núcleos P y E | 9 |

## D. Procesos

| N.º | Tarea | Hecha cuando | Depende de |
|---|---|---|---|
| 11 | ADR de la interfaz nativa | Cubre las seis primitivas de la decisión 0003. **Necesita tu aprobación** | |
| 12 | Entrada al sistema y espacios de memoria separados | Un programa de usuario hace una llamada. En CPU con Meltdown, el kernel no está en sus tablas | 7, 10, 11 |
| 13 | Objetos con permisos | Usar un identificador ajeno, cerrado o sin permiso devuelve un error, también con entradas aleatorias | 11, 12 |
| 14 | Canales, esperas y futex | Esperar a uno o a todos funciona sin perder avisos en pruebas de carga | 13 |
| 15 | Dos procesos que se comunican | Se intercambian mensajes; uno falla a propósito, el otro se entera y el kernel sigue | 14 |

## E. Cierre

| N.º | Tarea | Hecha cuando | Depende de |
|---|---|---|---|
| 16 | Pruebas de rendimiento | Arranque, cambio de contexto, llamada y mensaje quedan en un historial, con QEMU y portátiles separados. Incluye un prototipo mínimo del modo restringido y de la copia de un espacio ([0007](adr/0007-interfaz-nativa.md)) | 15 |
| 17 | Primera prueba en el Lenovo | Versión preliminar en Releases con SHA-256 e instrucciones. **La haces tú**; antes, copia de seguridad y clave de BitLocker | 3, 16 |

La primera prueba puede adelantarse a la tarea 3 si quieres salir de dudas antes: solo necesita que haya texto en
pantalla y registro de fallos.
