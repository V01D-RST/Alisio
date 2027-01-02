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

# Historial de rendimiento

Un archivo por equipo. **Las cifras de QEMU no dicen lo rápido que es Alisio**: sirven para ver si un cambio lo empeora mucho. Los
objetivos de [SPEC.md](../SPEC.md) se comprueban solo con las de los portátiles.

| Archivo | Equipo |
|---|---|
| `qemu-tcg.csv` | QEMU sin aceleración, en la nube. Cada instrucción se imita con otras: solo valen las diferencias grandes. |
| `qemu-kvm.csv` | QEMU con KVM, en CI. Las instrucciones son de verdad, pero avisar a otra CPU o entrar en la máquina virtual cuesta más que en un portátil. |
| `lenovo.csv` | El Lenovo. La primera fila sale de una [foto](../pruebas/01-lenovo-resultado.md), y el nombre de la CPU, del inventario. |
| `hp.csv`, `msi.csv` | Los otros portátiles. Todavía no hay cifras. |

## Añadir cifras

```sh
cargo xtask measure                     # arranca la imagen publicada tres veces en QEMU, teclea `medir` y guarda la mejor cifra de cada cosa
cargo xtask measure lenovo LOG01.TXT    # guarda las de un portátil, del registro que deja en el USB (docs/pruebas)
```

Las dos comparan la fila nueva con la última de la misma CPU. CI hace lo primero en cada pull request y enseña el resultado, pero no lo
guarda ni falla por él: los equipos de CI cambian. Su registro se guarda a mano con `cargo xtask measure qemu-kvm registro.txt`.

## Qué es cada columna

Las tres primeras y la última las escribe el kernel en cada arranque; las demás, el programa `measure`, cuando alguien teclea `medir`. De
cada operación se toma la media de un grupo de repeticiones que dura medio milisegundo, y de 20 grupos, el más rápido: a los otros los ha
molestado algo.

| Columna | Qué es |
|---|---|
| `firmware` | Desde que se enciende o se reinicia el equipo hasta que empieza el cargador. Incluye el tiempo en el menú de arranque. |
| `loader` | El cargador: leer los archivos y preparar la memoria. |
| `kernel` | Desde que empieza el kernel hasta que carga el primer programa. |
| `call` | Entrar en el kernel y volver, sin hacer nada más. |
| `guest call` | Lo mismo para un programa de otro sistema: llama, su traductor lo recibe y, sin hacer nada más, deja que siga. |
| `clone` | Copiar un espacio con 1 MiB que la copia tendrá para sí: 256 páginas que se comparten hasta que alguien escriba. |
| `first write` | Escribir por primera vez en una de esas páginas, que entonces se copia. |
| `switch` | Pasar de un hilo a otro del mismo programa en la misma CPU. Incluye una llamada para despertar al otro y otra para esperar. Las demás CPU están ocupadas. |
| `message` | Preguntar a otro programa y recibir la respuesta, con 8 bytes en cada mensaje: ida y vuelta. Las demás CPU están ocupadas. |
| `idle switch`, `idle message` | Lo mismo con las demás CPU libres. Si el kernel usa otra, hay que despertarla. |
| `full switch` | Como `switch`, con todas las CPU haciéndolo a la vez. Si es mucho mayor que `switch`, es que esperan unas por otras. |
| `thread lock`, `wait lock` | Cuánto han esperado en total las CPU durante el arranque por los candados de las colas de hilos, y por los de las esperas. |

Desde la tarea 8 de la fase 2, la consola y el driver del teclado también están en marcha mientras se mide. Solo trabajan cuando alguien
escribe en el registro, y `measure` lo hace entre una medida y otra. Desde la tarea 9, `measure` lo arranca el intérprete de órdenes, así
que está en un grupo dentro de otro.

Las unidades son microsegundos (`us`) y nanosegundos (`ns`). Una casilla vacía es algo que esa versión no medía.

## Qué dicen hasta ahora

**Lenovo**, un solo arranque:

- Del final del firmware al primer programa pasan 0,15 s. El objetivo es menos de 5 s hasta el escritorio, así que hay margen. Los 53 s del
  firmware incluyen elegir el USB a mano: no dicen nada.
- **El candado único de las esperas no sirve con 16 CPU.** Un cambio de hilo tarda 1,4 µs, y 30,8 µs si todas las CPU lo hacen a la vez.
  Entre todas hacen 0,52 millones por segundo, menos que una sola (0,71), y pasan casi todo ese tiempo esperando (456 ms entre todas).
  Es el peor caso a propósito, pero algo parecido hacen los juegos y las compilaciones con muchos hilos.
- El otro candado, el de la cola de hilos, casi no se esperaba (9 ms), pero solo porque el primero lo tapaba. Los dos están ya repartidos
  ([0009](../adr/0009-candados-de-las-esperas.md) y [0010](../adr/0010-cola-por-cpu.md)). Falta medirlo en el Lenovo, en la segunda
  prueba.
- Una llamada de un programa ajeno cuesta 0,6 µs, 6 veces una nuestra (0,1 µs). Lo decidirá el HP, donde cada llamada cuesta más: ver la
  [0008](../adr/0008-modo-restringido-y-copia.md).
- Un mensaje tarda más con las demás CPU ocupadas (7,1 µs) que libres (4,7 µs). Puede ser la barrera contra Spectre al cambiar de
  programa en la misma CPU: está sin medir por separado.

**QEMU con KVM:** con 2 CPU, el candado de las esperas no se notaba: con todas cambiando de hilo a la vez, cada cambio tardaba solo un 16 %
más. Con los dos candados repartidos (`6995aaec7`) y 4 CPU, tarda lo mismo que con una sola, 6,5 µs, y las esperas por los candados en todo el
arranque suman 0,14 ms. Esa fila **no se puede comparar** con la anterior del mismo procesador: aquella máquina de CI tenía 2 CPU.

**QEMU sin aceleración:** desde `dd82eec26`, `switch` sale un 64 % peor y `full switch` un 53 %, pero **no es del kernel**. Los datos de las
colas de hilos están ahora en el montón, y a veces caen en una página donde antes se ejecutó el firmware. QEMU conserva la traducción de ese
código, y mientras la conserva cada escritura en esa página es lenta. Con 2 GiB de memoria en vez de 512 MiB, o si se borran las páginas
antes de darlas al montón, desaparece, y `full switch` queda en menos de la mitad que antes: 47 µs en lugar de 104. Un procesador de verdad
no traduce nada, así que no se ha cambiado el kernel por esto. Ante una subida así sin motivo, repetir la medida con otra cantidad de
memoria antes de buscar el fallo. Volvió a pasar en la tarea 9: `clone` subió de 130 a 340 µs y `message`, de 118 a 175, y con 1 GiB las dos
versiones dan lo mismo (tres medidas de cada una, alternadas: `clone`, de 127 a 142 µs; `message`, de 113 a 143).
