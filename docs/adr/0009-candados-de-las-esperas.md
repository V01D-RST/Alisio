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

# 0009. Un candado para cada cosa que se espera

Aceptada el 2026-12-30.

## El problema

Todas las esperas pasaban por un solo candado: eventos, canales, respuestas y futex. En el Lenovo, con las 16 CPU cambiando de hilo a
la vez, entre todas hacían menos cambios por segundo que una sola ([medidas](../rendimiento/README.md)).

## Opciones

| Opción | A favor | En contra |
|---|---|---|
| Otro tipo de candado, con turnos o en cola | Un cambio pequeño | Medido: no sirve. Con 4 CPU, los tres tipos dan lo mismo, entre 0,9 y 1,2 millones de cambios por segundo |
| Retenerlo menos tiempo | La lógica no cambia | El trabajo ya es corto, unos 180 ns. Lo caro es que los datos viajen de una CPU a otra |
| Un candado por grupo de objetos, según su dirección | Pocos candados | Dos cosas sin relación pueden caer en el mismo grupo. Esperar a varias a la vez sigue necesitando varios candados |
| **Un candado en cada objeto** | Quien espera cosas distintas no comparte nada | Hay que pensar qué pasa cuando dos CPU tocan la misma espera a la vez |

## Decisión

**Qué tiene candado.** Cada evento, cada canal (con sus dos lados), cada respuesta y cada hilo. Las palabras de memoria que alguien espera
se reparten en 256 grupos, porque puede haber tantas como bytes. Los préstamos de importancia tienen uno común, pero solo se usa si
interviene un hilo de segundo plano.

**Cómo termina una espera.**

1. El hilo se apunta, una por una, en la fila de cada cosa que espera.
2. Quien tiene algo para él lo saca de esa fila y termina su espera con el candado del hilo. Solo uno puede: los demás ven que ya terminó y
   pasan al siguiente de la fila.
3. El hilo se borra del resto de las filas cuando despierta.

Para esperar varias cosas a la vez (`ALL`) se cogen todos los candados juntos, y se toma todo o nada.

**Orden.** Siempre el mismo, para que dos CPU no se esperen entre sí: canales, respuestas, eventos, grupos de palabras, hilos y préstamos.
Antes de todos va el de meter un canal dentro de otro, que es uno para todo el sistema y casi nadie usa ([0012](0012-grupos.md)).
Los del mismo tipo, por su dirección. Después van los de la cola de hilos, el montón y las páginas.

**Filas sin `unsafe` repartido.** Cada elemento de una fila comprueba, en cada uso, que quien lo toca tiene el candado de esa fila
(`locks.rs`). Un error detiene el sistema en vez de estropear memoria.

**Cómo se prueba.** Con `kernel/core/src/interleavings.rs`: ejecuta la lógica con varios hilos y prueba todos los órdenes posibles con hasta
tres interrupciones en mal momento. Todo lo que pueda pasar tiene que poder pasar también con las operaciones enteras, una detrás de otra.
Detecta avisos perdidos, mensajes repetidos, candados cruzados y préstamos que no terminan. Otra prueba exige que dos CPU con cosas
distintas no usen ningún candado en común: habría avisado de este problema sin el portátil.

## Resultado

Solo la lógica, sin el resto del kernel, en la máquina de desarrollo (4 CPU). Mediana de tres medidas, en millones de cambios por segundo
entre todas:

| CPU a la vez | Un candado | Repartido |
|---|---|---|
| 1 | 5,6 | 4,7 |
| 2 | 1,6 | 8,5 |
| 3 | 1,2 | 11,7 |
| 4 | 1,1 | 17,6 |

Con una sola CPU, cada cambio cuesta unos 30 ns más, porque coge más candados. **Sin probar en hardware real:** la cifra que decide es
`full switch` en el Lenovo.

## Lo que cambia y lo que no

- Los programas no notan nada: las llamadas y sus garantías son las de la [0007](0007-interfaz-nativa.md).
- Un hilo interrumpido o al que se le acaba el tiempo deja de prestar su importancia al despertar, no en el instante exacto.
- Quien espera la misma cosa sigue siendo atendido por orden de llegada. Entre cosas distintas no hay orden, como antes.
- El explorador supone que todas las CPU ven los cambios en el mismo orden. Lo poco que no va con candado explica en el código por qué vale.

## Qué nos haría cambiar de idea

- Que en el Lenovo `full switch` siga lejos de `switch` por culpa de estos candados. El de la cola de hilos se ha repartido después
  ([0010](0010-cola-por-cpu.md)).
- Que los préstamos se noten en trabajos de segundo plano: entonces, un candado por cadena de préstamos.
- Que 256 grupos de palabras sean pocos para un juego o un servidor.
