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

# Resultado de la prueba 1

Hecha por el usuario el 2026-12-30 en el Lenovo LOQ 15IAX9, con la imagen de `a27407d37`, siguiendo las
[instrucciones](01-lenovo.md).

| Qué se probaba | Resultado |
|---|---|
| Arrancar desde el USB con F12 | **Sí**, pero el USB no salía en la lista hasta quitarlo y volver a ponerlo, las dos veces |
| Texto en pantalla | **Sí** |
| Los 16 hilos de CPU, en 12 núcleos, con los P y los E distinguidos | **Sí** |
| Programas que se comunican, y uno que falla sin afectar a los demás | **Sí** |
| Reiniciar solo al terminar | **Sí** |
| Guardar el registro en el USB | **No**: la segunda vez arrancó como la primera, sin `LOG01.TXT` |

Sin acceso a los discos internos: esta versión no tiene ningún driver de disco.

## Por qué no se guardó el registro

El registro pasa de un arranque al siguiente en la RAM, y el cargador no lo encontró. Se sabe que:

- Volver a poner el USB no lo explica. No toca la RAM, y el cargador arrancó bien después.
- El kernel vuelca la caché de la CPU a la RAM antes de reiniciar.
- Quedan dos causas posibles: que el reinicio borre la RAM, o que el firmware use justo esa zona. El cargador no dice cuál, porque calla
  en los dos casos.

La próxima imagen lo dirá: qué encuentra en cada sitio, cómo pide el firmware que se reinicie y si alguien le ha pedido que borre la RAM.
También deja el registro entero en la pantalla, en códigos QR ([0011](../adr/0011-registro-en-pantalla.md)).

## Lo que salió en pantalla

Copiado de la foto. Lo anterior ya no cabía, y faltan los registros del programa que falla.

```
crash reports: saved on the USB drive
page tables: 68 KiB, 160 KiB from the loader freed
free memory: 24253 MiB
interrupts: x2apic; CPUs: 16; controllers for devices: 1
clock: 2803.200 MHz, according to the CPU
timer: tsc-deadline, 10 ticks of 1 ms took 10.001 ms
CPUs: 16 working, in 12 cores
CPUs: 8 are of performance cores, and 8 of efficient ones
protection: cleared buffers, ibrs always, bhi-dis, barrier between programs; unprotected if affected: ssb
programs: the CPU keeps them out of the kernel
measured: firmware 52979274 us, loader 119726 us, kernel 28429 us
init: hello from outside the kernel
init: another program says that 2 and 40 are 42
init-1: failing on purpose, to see that only this program ends
init-1 failed: null pointer: write to unmapped memory at 0x0
init: that program failed, and this one goes on
init: a new one says that 5 and 6 are 11
init: it ended when nobody needed it
init-4: measured: call 99 ns, guest call 603 ns
init-4: measured: clone 7426 ns, first write 893 ns
init-4: measured: idle switch 1789 ns, idle message 4733 ns
init-4: measured: switch 1408 ns, message 7075 ns
init-4: measured: full switch 30815 ns
init ended with code 0
measured: thread lock 8658 us, wait lock 456340 us
Alisio kernel 0.0.1 (a27407d37): boot complete, nothing else to do yet
The computer restarts in 60 s.
Start it from the USB drive again, and this will be saved there.
```
