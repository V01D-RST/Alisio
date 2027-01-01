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

# 0010. Una cola de hilos en cada CPU

Aceptada el 2026-12-30. Cambia la cola única de la [0006](0006-planificador.md). El reparto, los turnos y la elección de núcleo siguen
siendo los de allí.

## El problema

Con las esperas ya repartidas ([0009](0009-candados-de-las-esperas.md)), cada cambio de hilo seguía pasando por la cola común. La 0006 decía
qué hacer si las CPU acababan esperando por ella. Pasa: con 4 CPU cambiando de hilo a la vez, entre todas hacían ocho veces menos
cambios que una sola.

## Opciones

| Opción | A favor | En contra |
|---|---|---|
| Una cola por grupo de núcleos, como preveía la 0006 | Menos colas que comparar | Las 4 CPU de un grupo se seguirían frenando, y medido ya basta con 2 para notarlo |
| Una cola por CPU, y que cada una robe cuando no tenga nada | La más rápida y sencilla | El reparto deja de ser justo: 3 hilos en 2 CPU recibirían 50, 50 y 100 % |
| **Una cola por CPU, con las cuentas a la vista de todas** | Casi siempre, una CPU solo toca lo suyo, y el reparto sigue siendo justo | Más casos difíciles, que hay que probar en todos los órdenes posibles |

## Decisión

**Qué hay en cada CPU.** Su cola, los hilos que duermen en ella y un candado que lo protege todo, también los datos de los hilos que están
allí. El kernel retiene ese candado mientras cambia de pila. Quien necesita dos candados coge antes el de la CPU con el número más bajo.

**Lo que ven las demás**, sin candado: si está libre, lo que ha usado el primero de su cola y cuánto merece la CPU el hilo que tiene. Puede estar
anticuado: quien decide algo con ello lo comprueba después con el candado.

**Ninguna CPU descansa mientras un hilo espera.** Quien pone un hilo en una cola lo anuncia y después mira si hay alguna CPU libre. Quien se
queda libre lo anuncia y después mira si alguien espera. Por mucho que coincidan, uno de los dos ve al otro.

**El reparto sigue siendo justo** porque cada CPU compara su cola con las demás, como mucho cada 3 ms, y trae al hilo que menos ha usado si
le lleva 1 ms de ventaja a los suyos. Un hilo paga el tiempo en que alguien ha esperado en su cola, que se sabe con exactitud, o en
cualquiera, que se apunta solo si alguien espera durante mucho rato.

También compara, sin esperar a que pasen los 3 ms, si el siguiente de su cola ha usado bastante más que los que están recibiendo CPU. Esto se
añadió después. Si al comparar iba primero un hilo que solo necesitaba la CPU un instante, no se traía a nadie, y al terminar ese se ponía al que
más había usado. Si se repetía en cada turno, ese hilo se adelantaba cientos de milisegundos y luego esperaba segundos.

**Dónde va un hilo que despierta**

1. A una CPU libre, si la hay; la mejor para él, como en la 0006.
2. Si no, a la CPU del hilo que lo despierta, que suele bloquearse enseguida. Así, dos que se turnan, como un programa y el servicio al que
   pregunta, acaban juntos. Si no, cada turno necesitaría una interrupción a la otra CPU: en la simulación, 73 por milisegundo y CPU.
3. Si lo despierta el reloj, a la suya, salvo que otra tenga un hilo que la merezca mucho menos.

**Hasta 64 CPU.** Las listas de CPU libres y avisadas son números de 64 bits. Si hubiera más, el arranque avisa y no las usa. Los tres
portátiles tienen entre 8 y 16.

## Cómo se prueba

- La simulación de la 0006, con los relojes de las CPU desfasados hasta 10 µs. Encontró dos fallos: una resta que detenía el kernel y un
  hilo que recibía un 2 % de más. Desde que se corrigió lo anterior, también con interrupciones que llegan hasta 20 ms tarde, como en una
  máquina virtual con poco sitio.
- `scheduler/tests/concurrent.rs` prueba todos los órdenes posibles de varias CPU con hasta tres interrupciones en mal momento, y
  programas al azar. Encontró otro: una CPU avisada para un hilo recibía otro antes de llegar, y el primero esperaba con otra CPU libre.
- Dos CPU con hilos distintos no pueden usar ningún candado en común. Tantas parejas de hilos como CPU no pueden necesitar interrupciones.
  Cualquiera de las dos pruebas habría avisado de este problema sin el portátil.

## Resultado

Millones de cambios de hilo por segundo entre todas las CPU, con dos hilos en cada una que se turnan. Solo la lógica, sin el kernel
alrededor, en 4 CPU de verdad del entorno de desarrollo. Mediana de tres medidas:

| CPU a la vez | Una cola | Una por CPU |
|---:|---:|---:|
| 1 | 5,5 | 5,9 |
| 2 | 0,89 | 9,6 |
| 3 | 0,69 | 10,8 |
| 4 | 0,66 | 14,1 |

El sistema completo en QEMU sin aceleración y con 4 CPU: `full switch` baja de 104 a 47 µs, a poca distancia de `switch` (40 µs). La espera
por los candados de los hilos en todo el arranque pasa de 24 a 1,2 ms. Las dos versiones se midieron borrando antes la memoria del
kernel, por lo que explica [Historial de rendimiento](../rendimiento/README.md).

Sin probar en hardware real: la cifra que decide es `full switch` en el Lenovo, en la segunda prueba.

## Qué nos haría cambiar de idea

- Que en el Lenovo `full switch` siga lejos de `switch`. Los siguientes candidatos son el candado del montón y el de los permisos de cada
  programa.
- Que un juego o una compilación pierdan tiempo moviendo hilos de una CPU a otra. Entonces, mirar antes las CPU que comparten caché.
- Un equipo con más de 64 CPU.
