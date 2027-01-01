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

# Fase 2: tareas propuestas

Estado: **aprobada el 2026-12-30.** Cada fila es una issue del milestone ["Fase 2"](https://github.com/V01D-RST/Alisio/milestone/2): la tarea 1 es la
[#37](https://github.com/V01D-RST/Alisio/issues/37); la 2, la [#38](https://github.com/V01D-RST/Alisio/issues/38), y desde la 3, la tarea N es la issue N+38.

**Criterio de salida de la fase:** consola usable, y archivos que sobreviven a reinicios y a cortes de energía simulados. Los cortes se
prueban en QEMU. La consola y los reinicios, también en el Lenovo, con los archivos en el USB.

Todas incluyen sus pruebas y se comprueban con `cargo xtask check`. El orden es el de la lista.

## A. Lo que dejó la fase 1

| N.º | Tarea | Hecha cuando | Depende de |
|---|---|---|---|
| 1 | Repartir el candado de las esperas ([#37](https://github.com/V01D-RST/Alisio/issues/37)) | La simulación cubre el reparto nuevo, y en QEMU los hilos que esperan cosas distintas ya no se frenan. La cifra que vale sale de la prueba 2 | |
| 2 | Registro que no dependa de la RAM ([#38](https://github.com/V01D-RST/Alisio/issues/38)) | El cargador dice qué pasó con la RAM. Un fallo muestra también un código QR con el registro, y una captura de QEMU permite recuperarlo entero | |
| 3 | Grupos: límites y cierre de varios programas juntos | Un programa que pide toda la memoria o miles de hilos no perjudica a los demás, y al cerrar su grupo vuelve todo | 1 |

## B. Drivers fuera del kernel

| N.º | Tarea | Hecha cuando | Depende de |
|---|---|---|---|
| 4 | ADR de servicios, drivers y archivos | Dice cómo recibe un driver su dispositivo, cómo se encuentra un servicio, cómo se nombra un archivo y cómo son los anillos. **Necesita tu aprobación** | |
| 5 | Gestor de servicios y biblioteca del sistema | `init` arranca los servicios, los vigila y pone en marcha otra vez el que falle | 3, 4 |
| 6 | PCIe, dispositivos e interrupciones para programas | Un driver en su propio proceso maneja el dispositivo de pruebas de QEMU. Si falla, se reinicia sin afectar a nadie | 5 |
| 7 | IOMMU | Un dispositivo que intenta usar memoria que no es de su driver queda bloqueado, y el registro lo dice. Si el equipo no tiene IOMMU activa, también | 6 |

## C. Consola

| N.º | Tarea | Hecha cuando | Depende de |
|---|---|---|---|
| 8 | Teclado PS/2 y consola fuera del kernel | Se escribe en QEMU con teclado español, también `ñ` y tildes. Si el kernel falla, recupera la pantalla | 5 |
| 9 | Intérprete de órdenes | Permite ver y terminar programas, ver la memoria y los dispositivos, medir y reiniciar | 8 |

## D. USB y disco

| N.º | Tarea | Hecha cuando | Depende de |
|---|---|---|---|
| 10 | Controlador USB (xHCI), concentradores y teclado USB | En QEMU se conecta y desconecta un teclado en marcha, también a través de un concentrador | 7, 8 |
| 11 | Almacenamiento USB y FAT32 | El registro se guarda en el USB **sin reiniciar**. Solo se puede escribir en el USB del que arrancó, y una prueba lo comprueba con otro conectado | 10 |
| 12 | NVMe de solo lectura | Lee los discos de QEMU. Cualquier orden que no sea de lectura se rechaza, como dice la [0004](adr/0004-arranque-y-diagnostico.md), y el disco queda idéntico | 7 |
| 13 | **Prueba 2 en el Lenovo** | **La haces tú.** Teclado, consola, registro en el USB, lista de dispositivos y las cifras de la tarea 1 | 1 a 12 |

## E. Archivos

| N.º | Tarea | Hecha cuando | Depende de |
|---|---|---|---|
| 14 | ADR del sistema de archivos propio | Formato, copia en escritura, sumas de verificación e instantáneas. **Necesita tu aprobación** | 4 |
| 15 | Sistema de archivos, como biblioteca | En el entorno de desarrollo, se corta la energía en cada escritura posible y nunca se pierde lo confirmado. Un byte cambiado siempre se detecta | 14 |
| 16 | Servicio de archivos y caché en memoria | Varios programas leen y escriben a la vez, y la memoria de la caché se devuelve cuando hace falta | 11, 12, 15 |
| 17 | Archivos en la consola | Copiar, mover, borrar y ver archivos. QEMU se corta cientos de veces en momentos al azar y, al volver, todo es correcto | 9, 16 |

## F. Red, ACPI y C

| N.º | Tarea | Hecha cuando | Depende de |
|---|---|---|---|
| 18 | Driver de red Intel | Funciona con la red que imita QEMU, de la misma familia que la del HP | 7 |
| 19 | Red: IPv4, DHCP, DNS, UDP y TCP | Desde la consola se descarga un archivo por HTTP y llega intacto, también si se pierden paquetes | 18 |
| 20 | Intérprete de ACPI (AML) | Da los mismos resultados que ACPICA, que solo se usa en las pruebas. El equipo se apaga con una orden | 5 |
| 21 | Biblioteca de C mínima | Un programa en C usa memoria, archivos, hilos y texto | 16 |

## G. Cierre

| N.º | Tarea | Hecha cuando | Depende de |
|---|---|---|---|
| 22 | Medidas | Disco, red, memoria usada y cuánto cuesta tener los drivers fuera, frente al límite del 10 % de la [0001](adr/0001-kernel-hibrido.md) | 17, 19 |
| 23 | **Prueba 3 en el Lenovo** | **La haces tú.** Consola, y archivos en el USB que siguen ahí al reiniciar | 17, 22 |

## Lo que ha decidido el usuario

Aprobado también el 2026-12-30.

| Punto | Decisión | Por qué |
|---|---|---|
| Dónde se guardan los archivos en los portátiles | En una segunda partición del mismo USB | Los discos internos no se tocan hasta la fase 12. Grabar el USB lo borra entero, y antes se confirma cuál es, como siempre |
| Red de los portátiles | En la fase 4, donde ya estaba prevista | QEMU no imita la Realtek del Lenovo, y el HP no está disponible. En esta fase la red funciona solo en QEMU |
| Biblioteca de cifrado (HTTPS) | Se pedirá permiso cuando algo la necesite, en la fase 7a o la 5 | Estaba previsto pedirlo en esta fase, pero nada de aquí la usa. **Esta fase no añade ninguna dependencia al sistema** |
| Pruebas en el Lenovo | Dos: a mitad de fase y al final | La primera saca pronto los problemas del USB real, que es lo más arriesgado |

## Lo que queda fuera

- Wi-Fi, panel táctil, batería y suspensión: fase 4.
- Leer NTFS, ext4 y APFS: cuando haya un explorador de archivos, en la fase 3.
- IPv6: después de que IPv4 funcione.

## Lo que aún no se sabe

- **Si el Lenovo tiene la IOMMU activa.** Esa parte del registro no cabía en la foto. Si no la tiene, un driver que falle podría estropear la
  memoria de otros programas. Lo dirá la prueba 2 y, si hiciera falta cambiar algo en el firmware, lo decides tú.
- **Cuánto cuestan los drivers fuera del kernel en el HP**, el más lento. Se medirá cuando esté disponible.
