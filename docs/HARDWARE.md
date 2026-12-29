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
- Con Secure Boot ya desactivado, la primera prueba (tarea 17) no necesita cambiarlo.
- El teclado PS/2 permite leer teclas sin tener antes un driver de USB.
- Con un solo módulo, la memoria va a un canal: las medidas de rendimiento de este equipo deben anotarlo.
- Windows no indica si la virtualización está activada, porque su propio hipervisor está en marcha. Lo dice el
  registro de arranque del kernel, en `cpu virtualization`.

## B. Lenovo LOQ 15IAX9 y C. MSI Katana 15 B13V

Sin inventario todavía.

## CPU: datos públicos

Las pruebas de detección usan las tres CPU. Los enlaces están en `kernel/core/src/cpu.rs`.

| Equipo | Firma | De dónde sale | Vulnerabilidades que el kernel supone |
|---|---|---|---|
| HP | `806EA` | Inventario, y registro de otro 840 G5 con la misma placa | Todas |
| Lenovo | `90672`, por confirmar | Intel, y registro de un LOQ 15IAX9 con i5-12450HX | Spectre v1, v2 y v4, BHI, PBRSB y RFDS |
| MSI | `B06A2`, por confirmar | Solo Intel | Las mismas que el Lenovo |

El inventario no recoge lo que cada CPU declara corregido. En las pruebas se deduce de la lista de Intel, y el valor real se
verá en `cpu capabilities` en la primera prueba de cada equipo.

Reloj: el registro del LOQ 15IAX9 muestra que la CPU declara 2688 MHz. En el del 840 G5 la frecuencia sale de medirla, y eso
hará también el kernel si la CPU no la declara. En los dos hay TSC-deadline, x2APIC y reloj ACPI.

## Mapas de memoria públicos

Las pruebas del asignador usan los de un HP EliteBook 840 G5 con la misma placa y los de un LOQ 15IAX9, publicados por otros
usuarios de Linux. Los enlaces están en `kernel/core/src/page_allocator.rs`. En el HP, la dirección de 1 GiB está reservada:
de los cuatro sitios donde el cargador puede dejar el registro de fallos, allí sirven los tres primeros.
