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

# 0013. Servicios: cómo se encuentran, cómo se habla con ellos y qué pasa si fallan

Aceptada el 2026-12-30. Lo que ya está programado, y lo que falta, lo dice [la última parte](#qué-está-hecho).

Concreta la [0003](0003-objetos-y-anillos.md) y la [0007](0007-interfaz-nativa.md) para la fase 2. Va junto con la [0014](0014-drivers.md),
de drivers, y la [0015](0015-archivos.md), de archivos.

```
programa ──"files"────▶ archivos de una partición ──▶ driver del disco ────▶ disco
         ──"console"──▶ consola ◀── driver del teclado ◀── teclado
         ──"log"──────▶ registro
```

Cada nombre de la figura es un proceso aparte, y lo único que puede hacer es usar lo que le han dado.

## Cómo se encuentra un servicio

| Opción | A favor | En contra |
|---|---|---|
| Una lista global de nombres, a la que pregunta cualquiera | Lo más conocido | Todo programa puede intentar hablar con todo. Lo descarta la 0007 |
| Preguntar a quien te arrancó cada vez que hace falta algo | Se decide en el momento | `init` atiende todas las peticiones, y si se atasca se para todo |
| **Al nacer, cada programa recibe una lista de nombres con lo que puede usar** | Se ve de antemano qué puede hacer. Sin intermediario después | Lo que se quiera dar más tarde hay que enviarlo en un mensaje |

- La lista llega en el primer mensaje, junto a lo que ya recibe hoy: `"files"`, `"console"`, `"log"`… El nombre solo vale dentro de ese
  programa. **Lo que no está en su lista no existe para él.** [Fuchsia][fuchsia] hace algo parecido.
- Qué recibe cada servicio lo dice una tabla en `init`: programa, qué servicios usa, qué dispositivos lleva, sus límites y qué hacer si
  falla. De momento es código, y viaja en la misma copia del sistema. Una prueba comprueba que nadie dependa de sí mismo a través de otros.
- La consola, y luego el escritorio, dan a los programas que arrancan una parte de lo suyo, nunca más.
- `log` recibe lo que escriben los programas, lo guarda en un archivo cuando hay dónde y lo pasa al registro del kernel. Así sigue saliendo
  en la pantalla de fallo, y ningún otro programa escribe ahí directamente.

## Puertas y conexiones

Lo que hay en la lista es una **puerta**: el lado de un canal por el que solo se puede pedir una conexión. No hace falta nada nuevo en el
kernel: un ensayo en QEMU, con un solo programa que hacía todos los papeles, siguió estos tres pasos y la vuelta tras un fallo con las
llamadas de hoy.

1. Al arrancar un programa, quien lo arranca crea una puerta por cada servicio. Da un lado al programa y el otro al servicio, con lo que ese
   programa puede hacer: «solo lectura», «esta carpeta», «se llama así». El programa no puede cambiarlo ni mentir sobre quién es.
2. Para conectarse, el programa crea un canal y envía un lado por la puerta. No espera respuesta: ya puede enviar su primera petición.
3. Lo que se envía a un servicio que aún no ha arrancado espera en el canal. Por eso **no hay orden de arranque**: todos arrancan a la vez.

Quien no es `init` y quiere dar una puerta a otro hace lo mismo: la crea y se la presenta al servicio por su propia conexión, que solo la
acepta con los mismos permisos o menos.

## Si un servicio falla

- `init` lo ve terminar y lo arranca otra vez, en un grupo nuevo. Conserva una copia del lado de cada puerta que tenía el servicio, que
  nunca usa, y se la entrega al nuevo. Cualquiera que haya creado una puerta hace lo mismo con la suya. **Las puertas sobreviven; las
  conexiones, no.**
- Quien tenía una conexión recibe un error y vuelve a llamar a la misma puerta. Si no tenía respuesta, no sabe si su petición se cumplió:
  repetirla o no depende de cuál sea, así que la biblioteca no lo hace por su cuenta.
- La espera antes de cada arranque crece: nada, 0,1 s, 1 s… Con cinco fallos en un minuto se da por perdido: se cierran sus puertas, el
  registro lo dice y el resto del sistema sigue.
- Un servicio atascado, que no termina, no se detecta solo. Quien espera puede poner un límite, y la consola puede cerrarlo.
- **Si falla `init`, el sistema se detiene como con un fallo del kernel**, con su pantalla y su registro. Por eso hace lo mínimo: arrancar,
  vigilar y repartir.
- **Al apagar o reiniciar**, `init` pide a cada servicio que termine, en el orden contrario a quién usa a quién: primero los programas,
  luego los archivos, y al final los discos. Quien no lo hace a tiempo se cierra, y queda dicho.

## Mensajes

Cada servicio tiene su lista de peticiones en un módulo de Rust que usan los dos lados, con pruebas: una petición desconocida o mal formada
da error, nunca un fallo. Se descarta un lenguaje propio para describirlas, con su generador de código: todos los que las usan se compilan
juntos.

Un servicio no se fía de sus clientes: cada conexión tiene un máximo de archivos abiertos, memorias y peticiones pendientes.

## Anillos

Los mensajes sirven para pedir cosas sueltas. Para datos (disco, red, archivos grandes) hay demasiados: en el Lenovo, cada pregunta con su
respuesta tarda entre 4,7 y 7,1 µs.

| Opción | A favor | En contra |
|---|---|---|
| Solo mensajes | Nada nuevo | Una ida y vuelta por cada bloque |
| Anillos en el kernel, como [`io_uring`][uring] | El kernel comprueba cada petición | Código complejo en el kernel, y aquí quien atiende es otro proceso: el kernel solo haría de intermediario |
| **Anillos en memoria compartida, entre los dos procesos** | Si los dos están ocupados, ninguna llamada | Cada lado tiene que desconfiar de lo que lee |

**Forma.** Dos colas, y en cada una escribe un solo lado y lee el otro:

| | Peticiones | Resultados |
|---|---|---|
| Escribe | El cliente | El servicio |
| Cada una ocupa | 64 bytes: qué se pide, un identificador, dónde y cuánto | 16 bytes: el identificador, y un error o una cantidad |
| Orden | El de llegada | Cualquiera: lo que acaba antes sale antes |

- Caben una potencia de dos, hasta 4096. La memoria la pone el cliente, así que cuenta en su grupo.
- Los datos no van en las colas. Van en memorias que el cliente presenta una sola vez, por el canal, y que cada petición menciona por su
  número. Así un driver las presta a su dispositivo una vez, y no en cada petición.
- El cliente no puede tener más peticiones pendientes que sitio para sus resultados, así que un servicio nunca espera por un cliente lento.

**Avisos.** Quien se queda sin trabajo apunta que se va a dormir, mira una vez más y espera a que cambie el contador del otro. Quien añade
algo solo hace una llamada si ve ese apunte. La espera incluye también el cierre de la conexión: si el otro lado muere, nadie se queda
esperando para siempre.

**Desconfianza.** El otro lado puede cambiar esa memoria en cualquier momento. Por eso:

- Cada petición se copia una vez, y se comprueba y se usa la copia. Con los nombres de archivo, igual.
- Cada lado guarda sus propios contadores y nunca los lee de la memoria compartida. Si el del otro es imposible, se cierra la conexión.
- Las memorias que presenta un cliente tienen que ser normales. Una que rellenara él mismo, como las de los archivos, podría dejar al
  servicio esperando.

La lógica irá en una biblioteca aparte, probada con todos los órdenes posibles (`kernel/core/src/interleavings.rs`) y con un lado que
miente.

**Límite conocido.** Un anillo no presta la importancia de quien espera, como sí hace un mensaje. Los servicios corren con importancia
normal. Si el audio necesita más, se decidirá con el permiso que dejó abierto la 0007.

## Biblioteca del sistema

Por ahora sigue siendo un módulo que se compila dentro de cada programa nuestro, porque todos viajan juntos. La que se carga aparte, y que
no cambia entre versiones, llega con la biblioteca de C (tarea 21), la primera que pueden usar programas compilados fuera.

## Qué añaden al kernel las tres decisiones

| Tarea | Qué |
|---|---|
| 5 | Casi nada: `init` recibe `Machine`, el permiso para usar el registro del kernel. Desaparece `LOG` sin permiso |
| 6 | `Device` e `Interrupt`, la memoria de los registros de un dispositivo, y prestarle memoria |
| 7 | Nada en la interfaz: las mismas llamadas, con la IOMMU detrás |
| 8 | Los puertos de los dispositivos antiguos y la memoria de la pantalla |
| 9 | Cuánta memoria hay, con `Machine`. Reiniciar se pensó igual, y no hizo falta: ver la [0017](0017-interprete-de-ordenes.md) |
| 16 | `Queue`, para vigilar más de 128 cosas a la vez, y las memorias que alguien rellena cuando hacen falta |

`Timer`, prevista para esta fase en la 0007, se deja hasta que algo la necesite: todas las esperas ya tienen un límite de tiempo.

## Qué está hecho

En la tarea 5: los nombres al nacer, las puertas y las conexiones, la biblioteca para quien pide y para quien atiende, el gestor de `init`
con su tabla, el cierre en orden y el servicio `log`. Está en `user/src/`, y probado en QEMU con servicios que fallan, no terminan o no
miran sus puertas, y con clientes que mienten. **Sin probar en hardware real.**

En la tarea 8: la [consola y el driver del teclado](0016-consola-y-teclado.md), y seguir el registro en directo a través de `log`. Un servicio
puede esperar además a algo suyo, como un aviso de su dispositivo, y se turna con sus clientes.

En la tarea 9: que un programa arranque otros con parte de lo suyo, preguntar a `init` y reiniciar el equipo. La
[0017](0017-interprete-de-ordenes.md) cambia una cosa: no se reinicia con el permiso `Machine`, sino que lo pide `init` al terminar.

En la tarea 11: el registro se guarda en un archivo. No lo hace `log`, como dice arriba, sino otro programa que lo sigue, para que un USB
atascado no deje a los demás sin poder escribir en él. Lo explica la [0019](0019-almacenamiento.md).

Lo demás llega con lo primero que lo use, para poder probarlo de verdad. No cambia lo decidido, solo cuándo:

| Qué | Cuándo |
|---|---|
| Los anillos | Tarea 12, el primer disco que atiende varias órdenes a la vez: con un USB no ahorran nada |
| Qué puede hacer cada cliente («solo lectura», «esta carpeta») | Tarea 16, los archivos |

Cifras elegidas, que se pueden cambiar sin otra decisión:

- Un servicio atiende hasta 31 clientes con 3 conexiones cada uno: son las que caben en una sola espera. Desde la
  [0017](0017-interprete-de-ordenes.md), 19 son de la tabla y 12, presentados. La cuarta conexión espera a que el mismo cliente cierre otra,
  y así nadie deja sin sitio a los demás.
- Las pausas antes de arrancar otra vez son 0, 0,1, 1 y 10 s. El quinto fallo en un minuto es el último.
- Al apagar, cada servicio tiene 5 s desde que nadie lo necesita.
- Un programa espera como mucho 1 s a que su línea quede escrita en el registro. Si `log` falla a medias, la vuelve a enviar: puede salir
  dos veces, y solo se pierde si `log` tarda más en volver.

## Qué nos haría cambiar de idea

- Que los servicios que instale el usuario necesiten su propia tabla. Entonces saldría del código a un archivo.
- Que con cientos de programas sean demasiadas puertas para un servicio. Entonces, una para todos los que tengan los mismos permisos.
- Que las medidas de la tarea 22 superen el 10 % de CPU de la [0001](0001-kernel-hibrido.md).

[fuchsia]: https://fuchsia.dev/fuchsia-src/concepts/components/v2/capabilities/protocol
[uring]: https://man7.org/linux/man-pages/man7/io_uring.7.html
