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

# Hardware confirmado

Datos leídos en los equipos con el [script de inventario](../tools/hwinfo/README.md). Lo que no aparece aquí sigue siendo una
suposición de [`SPEC.md`](SPEC.md), sección 2, y no se escriben drivers para ello. Los identificadores son `fabricante:dispositivo`.

## A. HP EliteBook 840 G5

Inventario del 2026-12-28.

| Parte | Dato | Identificador |
|---|---|---|
| CPU | Core i7-8650U, 4 núcleos iguales, 8 hilos, 8 MB de L3 | Familia 6, modelo 142, revisión 10 |
| RAM | 16 GB DDR4-2400 en un solo módulo | |
| Gráfica | Intel UHD 620, la única | `8086:5917` |
| Pantalla interna | 1920x1080 a 60 Hz | `BOE072C` |
| Disco | NVMe de 477 GB, sectores de 512 bytes (4096 físicos). Sin VMD | `10ec:5765` |
| Red por cable | Intel I219-LM | `8086:15d7` |
| Wi-Fi | Intel 8265 | `8086:24fd` |
| Bluetooth | Intel, por USB | `8087:0a2b` |
| USB | xHCI del chipset y xHCI de Thunderbolt 3 | `8086:9d2f`, `8086:15db` |
| Teclado | PS/2 | `HPQ8002` |
| Panel táctil | Synaptics, HID por I2C; también aparece como ratón PS/2 | `SYNA3071` en `8086:9d60` |
| Audio | Intel Smart Sound, con códec Conexant | `8086:9d71`, `14f1:2008` |
| Cámara | USB | `0408:5371` |
| Módulo de seguridad | TPM 2.0 de Infineon | `IFX0763` |
| Firmware | HP Q78 01.31.00, del 2025-03-10. UEFI, con Secure Boot y BitLocker desactivados | Placa `83B2` |
| Suspensión | S3 e hibernación. Sin S0 de baja energía | |
| Batería | 50,0 Wh de diseño, 32,3 Wh reales | |

Qué cambia para el proyecto:

- No lleva la AMD RX 540 que `SPEC.md` daba como posible: basta con el driver de Intel.
- Con Secure Boot ya desactivado, probar en este equipo no obliga a cambiarlo.
- El teclado PS/2 permite leer teclas sin tener antes un driver de USB.
- Con un solo módulo, la memoria va a un canal: las medidas de rendimiento de este equipo deben anotarlo.
- Windows no indica si la virtualización está activada, porque su propio hipervisor está en marcha. Lo dice el
  registro de arranque del kernel, en `cpu virtualization`.

## B. Lenovo LOQ 15IAX9

Inventario del 2026-12-29.

| Parte | Dato | Identificador |
|---|---|---|
| CPU | Core i5-12600HX, 4 núcleos P y 8 E, 16 hilos, 18 MB de L3 | Familia 6, modelo 151, revisión 2 |
| RAM | 24 GB DDR5-4800, en dos módulos de 12 GB | |
| Gráfica integrada | Intel UHD | `8086:4688` |
| Gráfica dedicada | NVIDIA RTX 4050 Laptop, 6 GB | `10de:28e1` |
| Pantalla interna | 1920x1080 a 144 Hz, conectada a la Intel | `CSW150F` |
| Disco 1 | NVMe Samsung 970 de 932 GB, sectores de 512 bytes. Sin VMD | `144d:a808` |
| Disco 2 | NVMe Micron de 477 GB, sectores de 512 bytes (4096 físicos). Sin VMD | `1344:5425` |
| SATA | Controlador sin discos | `8086:7ae3` |
| Red por cable | Realtek Gigabit, revisión 15 | `10ec:8168` |
| Wi-Fi | Intel AX203, integrado en el chipset | `8086:7af0` |
| Bluetooth | Intel, por USB | `8087:0026` |
| USB | Un solo xHCI, del chipset | `8086:7ae0` |
| Teclado | PS/2 | `MSFT0001` |
| Panel táctil | ELAN, HID por I2C | `ELAN06FA` en el bus I2C del chipset |
| Audio | Intel Smart Sound, con códec Realtek. El de los monitores, por la NVIDIA | `8086:7ad0`, `10ec:0257`, `10de:22be` |
| Cámara | USB | `04f2:b7ec` |
| Otro USB | Dispositivo HID, función sin confirmar | `048d:c996` |
| Módulo de seguridad | TPM 2.0 de Intel, en el firmware | `INTC6001` |
| Firmware | NECN54WW, del 2026-09-30. UEFI, con Secure Boot desactivado | Placa `LNVNB161216` |
| Suspensión | S3 e hibernación. Sin S0 de baja energía | |
| Batería | 60,0 Wh de diseño, 58,5 Wh reales | |

Qué cambia para el proyecto:

- Se confirma el caso base de `SPEC.md`: la Intel muestra la imagen y la NVIDIA puede quedarse apagada. Falta saber a qué
  gráfica va cada salida de vídeo y si hay conmutador (MUX).
- Con Secure Boot ya desactivado, probar en este equipo no obliga a cambiarlo.
- El teclado PS/2 y el panel táctil HID por I2C son del mismo tipo que los del HP: deberían servir los mismos drivers.
- La red por cable es Realtek y la del HP, Intel: hacen falta dos drivers.
- Tiene dos discos internos, y ninguno se toca hasta la fase 12.
- **Arranca desde USB con F12**, pero el USB no sale en la lista hasta quitarlo y volver a ponerlo. Parece cosa del firmware: después
  arranca bien.
- El registro de Alisio no se conserva en la RAM al reiniciar. [Detalles](pruebas/01-lenovo-resultado.md).
- **BitLocker, desactivado** en la unidad `C:`, según `manage-bde -status` del 2026-12-30: 0 % cifrado y sin claves. Ese programa no
  muestra ninguna unidad en el otro disco.

## C. MSI Katana 15 B13V

Sin inventario todavía.

## CPU: datos públicos

Las pruebas de detección usan las tres CPU. Los enlaces están en `kernel/core/src/cpu.rs`.

| Equipo | Firma | De dónde sale | Vulnerabilidades que el kernel supone |
|---|---|---|---|
| HP | `806EA` | Inventario, y registro de otro 840 G5 con la misma placa | Todas |
| Lenovo | `90672` | Inventario, y registro de un LOQ 15IAX9 con i5-12450HX | Spectre v1, v2 y v4, BHI, PBRSB y RFDS |
| MSI | `B06A2`, por confirmar | Solo Intel | Las mismas que el Lenovo |

El inventario no recoge lo que cada CPU declara corregido. En las pruebas se deduce de la lista de Intel, y el valor real se
verá en `cpu capabilities` en la primera prueba de cada equipo. En la del Lenovo esa línea no cabía en la foto, pero sí las protecciones que
elige el kernel, que incluyen las de BHI y RFDS.

Reloj: el Lenovo declara 2803,2 MHz, y el reloj del chipset lo confirma. El LOQ 15IAX9 del registro público, con otra CPU, 2688 MHz.
En el del 840 G5 la frecuencia sale de medirla, y eso hará también el kernel si la CPU no la declara. En los dos hay TSC-deadline,
x2APIC y reloj ACPI, y el Lenovo ya los ha usado.

## Mapas de memoria públicos

Las pruebas del asignador usan los de un HP EliteBook 840 G5 con la misma placa y los de un LOQ 15IAX9, publicados por otros
usuarios de Linux. Los enlaces están en `kernel/core/src/page_allocator.rs`. En el HP, la dirección de 1 GiB está reservada:
de los cuatro sitios donde el cargador puede dejar el registro de fallos, allí sirven los tres primeros.
