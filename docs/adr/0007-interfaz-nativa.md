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

# 0007. Interfaz nativa: objetos, una sola espera y modo restringido

Aceptada el 2026-12-29.

Concreta la [0003](0003-objetos-y-anillos.md): qué puede pedir un programa al kernel y cómo caben ahí Windows, Linux y Android
sin rediseñarlo después. Es un diseño: aquí no hay nada programado ni medido.

## Lo que sería caro cambiar después

| Punto | Elegido | Descartado, y por qué |
|---|---|---|
| Qué queda fijo entre versiones | **La biblioteca del sistema.** Los números de llamada pueden cambiar en cada versión, porque kernel y biblioteca viajan juntos en la misma copia A/B. Así lo hacen Windows, macOS y Fuchsia | Números fijos, como Linux: cada error se queda para siempre |
| Cómo se nombra algo | **Solo con un identificador que te han dado.** Un proceso nace con uno: el canal con quien lo creó. No hay rutas, números de proceso ni permisos globales | Nombres globales y permisos por usuario: todo programa puede intentar abrirlo todo |
| Cómo se espera | **Una sola llamada**, que mezcla objetos y direcciones de memoria | Una por cada tipo: no se podría esperar a dos cosas distintas a la vez |
| Dónde vive la sincronización de Windows | **En el kernel**, como objetos: evento, semáforo y mutex con dueño | En la capa de Windows: esperar a todos de forma atómica sale lento o mal. Linux acabó añadiendo [`ntsync`][ntsync] para Wine |
| Cómo corre un programa de otro sistema | **Modo restringido:** el programa y su traductor comparten hilo, pero el programa no ve la memoria del traductor | Un proceso aparte para el traductor: dos cambios de proceso en cada llamada de Linux |
| Señales y `fork` en programas nativos | **No hay.** Existen las piezas para que el traductor de Linux los ofrezca | Tenerlos: complican todos los programas y bibliotecas, para siempre |
| Avisos entre programas | **Canales con límite.** Si está lleno, quien envía lo sabe y puede esperar | Colas sin límite: un programa que no lee agota la memoria del kernel |

## Objetos

Un identificador es un número de 32 bits que solo vale dentro de su proceso. Lleva permisos (leer, escribir, ejecutar, avisar,
esperar, copiar, enviar, controlar) que se pueden quitar, pero nunca añadir. Usar uno cerrado, ajeno o sin permiso da error.

| Objeto | Para qué | Se puede esperar a que… | Cuándo |
|---|---|---|---|
| `Process` | Un programa: sus identificadores y su memoria | termine | Tarea 13 |
| `Thread` | Un hilo | termine | 13 |
| `Memory` | Páginas que se pueden compartir | | 13 |
| `Space` | Qué memoria se ve y en qué dirección | | 13 |
| `Channel`, `Reply` | Mensajes que pueden llevar objetos, y su respuesta | haya un mensaje, haya sitio o se cierre el otro lado | 14 |
| `Event` | Un aviso. Se borra solo al recibirlo, o a mano | esté activo | 14 |
| `Timer`, `Queue` | Vencimientos, y vigilar miles de objetos a la vez | venza, haya algo | Fase 2 |
| `Interrupt`, `Device`, `Group` | Drivers en procesos aparte, y límites y cierre de varios procesos juntos | | Fase 2 |
| `Timeline` | Un número que solo sube | llegue a un valor | Fase 6a |
| `Semaphore`, `Mutex` | Los de Windows | quede alguno, esté libre | Fase 8 |

Las tareas 12 a 15 programan solo las que llevan su número. Las demás se añaden sin cambiar lo anterior: cada una es otro
objeto al que se puede esperar.

## Las seis primitivas de la 0003

**1. Esperar a uno o a todos**

- `wait(any | all, lista, límite)`, con 128 elementos como mucho. Windows llega a 64 y Linux a [128][waitv].
- Con *any* gana el primero de la lista que esté listo, y solo ese se consume, como en [Windows][wfmo].
- Con *all* no se consume nada hasta que todos estén listos en el mismo instante.
- El límite es un instante, no una duración: así se puede repetir una espera interrumpida sin alargarla.

**2. Futex**

- La lista también acepta «mientras en esta dirección siga este valor», de 1, 2, 4 u 8 bytes, que son los tamaños de
  [Windows][woa]. Solo vale con *any*.
- `wake(dirección, cuántos)` despierta a quienes esperan. `requeue` los pasa a otra dirección sin despertarlos, si el valor no ha
  cambiado.
- Lo que identifica la espera es la página de memoria, no la dirección. Por eso sirve igual entre procesos.

**3. Interrumpir un hilo y desviarlo**

- `interrupt(hilo)` termina su espera sin consumir nada. Si está en modo restringido, lo saca de él.
- Si no estaba en ninguno de los dos casos, se recuerda para la próxima vez. Ningún aviso se pierde, aunque varios seguidos
  cuentan como uno.
- Al salir del modo restringido, los registros del programa quedan en memoria del traductor. Cambiarlos antes de volver es lo que
  hace falta para lanzar un manejador de señales, y también para las llamadas asíncronas y las pausas de hilos de Windows.

**4. Clonar un espacio de memoria**

- `clone(espacio)` crea otro igual. Cada zona dice qué pasa con ella: se copia al escribir, se comparte, se omite o empieza a
  cero. Son los cuatro casos de [Linux][madvise] y [BSD][minherit].
- Cada página lleva la cuenta de quién la usa. Así no se forman cadenas de copias al clonar una y otra vez.
- Lo que esté usando un dispositivo se copia en el momento, para que no escriba en la copia equivocada.
- El traductor queda fuera de la copia, y arranca el hilo del hijo con los registros del padre.

**5. Herencia de prioridad entre procesos**

- Regla única: **quien espera presta su importancia a quien le hace esperar**, y también a quien haga esperar a este.
- En un canal, `call` envía y espera la respuesta. El mensaje llega con un objeto `Reply` de un solo uso. El préstamo es para el
  hilo que recibe el mensaje, que puede pasárselo a otro, y dura hasta que se responde. Si el `Reply` se cierra sin responder,
  también porque el proceso falle, quien llamó recibe un error.
- En un futex, quien espera indica qué hilo es el dueño, y se puede cambiar después. Con eso se hacen los de Linux con herencia
  y [binder][binder], cuyas llamadas también heredan la prioridad.

**6. Memoria y sincronización con la gráfica**

- Un `Memory` puede venir de un driver, con su tipo de caché, y se envía por un canal como cualquier otro.
- `Timeline` equivale a los semáforos de línea de tiempo de [Vulkan][vulkan] y a los `syncobj` de [Linux][syncobj]. Se puede
  esperar a un valor que aún nadie ha prometido.
- El compositor vigila las ventanas con una `Queue`: un programa que nunca termina su imagen no lo para. Si el driver falla,
  las esperas acaban con error.

## Modo restringido

- La parte baja de la memoria es del programa, y la alta, del traductor. En modo restringido solo existe la baja. El traductor ve
  las dos, así que lee los datos del programa sin llamar al kernel.
- `enter(espacio, registros)` pasa a ejecutar el programa. Vuelve al traductor, en el mismo hilo, cuando el programa hace una
  llamada, falla o alguien lo interrumpe.
- El programa no puede llamar a nuestro kernel: todas sus llamadas van al traductor.
- Un traductor puede atender varios espacios, así que los procesos de Linux que cooperan pueden compartirlo. Un fallo del
  traductor los cierra a todos: los programas que no tienen relación llevan cada uno el suyo.
- Es la idea de [Starnix][starnix], ya elegida en la [0002](0002-linux-como-base.md). No se usa su código.

## Detalles de la llamada

- Instrucción `SYSCALL`, solo en 64 bits. Número en `rax` y hasta seis argumentos en `rdi`, `rsi`, `rdx`, `r10`, `r8` y `r9`.
- Vuelven un error en `rax` (0 si fue bien) y un valor en `rdx`. El resto se conserva, salvo `rcx` y `r11`, que pisa la CPU.
- Un número, una opción o un permiso desconocidos dan error, nunca se ignoran.
- Un mensaje lleva hasta 4 KiB y 16 objetos. Lo grande va en un `Memory`. Si el envío falla, los objetos siguen siendo de quien
  envía. Es fácil subir estos límites; bajarlos, no.
- Los anillos entre procesos son memoria compartida más futex: solo hay llamadas cuando el otro lado duerme. No hace falta nada
  más en el kernel.
- En el HP cada llamada cuesta más. Por eso `call` junta dos en una, y el reloj se leerá sin llamar.
- El kernel solo carga el primer programa. Los demás los carga quien los crea, con sus propias llamadas.
- Un fallo en un programa nativo lo termina, y quien tenga su `Process` se entera y sabe por qué.

En la fase 1, los programas de prueba se compilan junto con el kernel. La biblioteca separada llega en la fase 2.

## Lo que queda abierto

- ~~Qué pasa si falta memoria cuando un programa usa la que ya había pedido.~~ Decidido en la [0012](0012-grupos.md).
- **Prioridad para audio y vídeo.** Será un permiso que se concede, no algo que un programa se pueda poner solo.
- **Programas de 32 bits de Windows.** Su código corre en el modo restringido, que tendrá que admitir 32 bits. Se detalla en la
  fase 8.

## Riesgo mayor, y cómo adelantarlo

El modo restringido sostiene Linux, los lenguajes, Windows y Android, pero no se usaría hasta la fase 7a. Si en el HP sale caro, lo
sabríamos muy tarde. Por eso la **tarea 16 incluirá un prototipo mínimo** del modo restringido y de la copia de un espacio, y la
primera prueba en el HP dará su coste real.

## Qué nos haría cambiar de idea

- Que el prototipo no pueda expresar alguna de las seis primitivas sin rodeos.
- Que en el HP la ida y vuelta al traductor sea tan cara que las llamadas frecuentes de Linux tengan que ir en el kernel (0002).
- Que un driver con canales y anillos pase del límite de la [0001](0001-kernel-hibrido.md): un 10 % de CPU adicional.

[ntsync]: https://docs.kernel.org/userspace-api/ntsync.html
[waitv]: https://docs.kernel.org/userspace-api/futex2.html
[wfmo]: https://learn.microsoft.com/en-us/windows/win32/api/synchapi/nf-synchapi-waitformultipleobjects
[woa]: https://learn.microsoft.com/en-us/windows/win32/api/synchapi/nf-synchapi-waitonaddress
[madvise]: https://man7.org/linux/man-pages/man2/madvise.2.html
[minherit]: https://man.freebsd.org/cgi/man.cgi?query=minherit&sektion=2
[binder]: https://source.android.com/docs/core/architecture/hidl/binder-ipc
[vulkan]: https://github.com/KhronosGroup/Vulkan-Docs/blob/main/chapters/synchronization.adoc
[syncobj]: https://docs.kernel.org/gpu/drm-mm.html
[starnix]: https://fuchsia.dev/fuchsia-src/contribute/governance/rfcs/0261_fast_and_efficient_user_space_kernel_emulation
