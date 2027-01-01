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

# 0006. Una sola cola de hilos, reparto por tiempo usado y elección de núcleo

Aceptada el 2026-12-29. Desde el 2026-12-30 ya no hay una sola cola, sino una por CPU: [0010](0010-cola-por-cpu.md). El reparto y la
elección de núcleo siguen siendo los de aquí, pero los hilos de un mismo programa comparten su parte: [0012](0012-grupos.md).

## Opciones

| Opción | A favor | En contra |
|---|---|---|
| Una cola por CPU, que se roban hilos | Escala a decenas de núcleos | Repartir por igual entre CPU es difícil, y los fallos son raros y difíciles de repetir |
| **Una cola para todas** | El reparto es justo por construcción, y ninguna CPU descansa mientras un hilo espera | Todas comparten un candado |
| Prioridades fijas | Muy simple | Un hilo con mucha prioridad deja a los demás sin CPU |
| **Turno para quien menos ha usado** | Nadie se queda sin CPU, y quien duerme mucho responde enseguida | Hay que evitar que se acumule crédito |

Los tres portátiles tienen entre 8 y 16 hilos de hardware. El candado se tiene mucho menos tiempo que en un servidor.

## Decisión

**Reparto**

- Cada hilo lleva la cuenta de la CPU que ha usado mientras otro esperaba. Usar una CPU que nadie quería sale gratis.
- Los turnos duran 3 ms. Al acabar, sigue quien menos haya usado. Un hilo que despierta interrumpe a otro solo si le lleva
  más de 1 ms de ventaja.
- Dormir no acumula más ventaja que un turno. Un hilo nuevo empieza debiendo uno: si no, una cadena de hilos cortos, como al
  compilar, dejaría a los demás sin CPU. Una prueba lo reproduce.
- Dos niveles: normal y segundo plano. El segundo recibe 1/16 cuando falta CPU, y toda la que sobre.

**Elección de núcleo**, solo cuando hay varias CPU libres

| Hilo | Primero | Después | Al final |
|---|---|---|---|
| Normal | Núcleo P entero | Núcleo E | La otra mitad de un núcleo ocupado |
| Segundo plano | Núcleo E | Núcleo P entero | La otra mitad de un núcleo ocupado |

Si empatan, la última que usó. Cuando un núcleo mejor lleva 1 ms libre en conjunto, el hilo se muda a él. Dos hilos
intercambian sus núcleos si ganan ambos.

**Reposo.** Una CPU sin hilos duerme sin temporizador hasta que haya algo que hacer.

**Dónde está.** La lógica no toca el hardware y se prueba con una simulación (`kernel/core/src/scheduler.rs`). El kernel
cambia las pilas y avisa a las otras CPU (`kernel/src/threads.rs`).

## Lo que queda fuera

- **Intel Thread Director**, que dice en cada momento qué núcleo rinde más. QEMU no lo imita: se añadirá, con medidas, cuando
  se pueda probar en el Lenovo y el MSI. Cambiará la tabla de costes, no el resto.
- Prioridad para audio y vídeo: cuando haya con qué medir los cortes.
- Estados de reposo más profundos que `hlt`: con la gestión de energía.

## Qué nos haría cambiar de idea

Que las medidas de la tarea 16, o las de los portátiles, muestren a las CPU esperando por el candado. Entonces, una cola por
grupo de núcleos con el mismo reparto.
