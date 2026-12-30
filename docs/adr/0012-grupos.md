# 0012. Grupos: cuánto puede gastar un programa y cómo se cierra todo junto

Aceptada el 2026-12-30. Cierra lo que la [0007](0007-interfaz-nativa.md) y la [0008](0008-modo-restringido-y-copia.md) dejaron para `Group`.

## El problema

Hasta ahora un programa podía dejar sin memoria a los demás, crear tantos hilos como cupieran y quedarse así con casi toda la CPU. Sus hijos
seguían vivos al terminar él. Y dos canales metidos cada uno en un mensaje del otro no se liberaban nunca.

## Qué es un grupo

- Un objeto más, con sus permisos. Dentro hay procesos y otros grupos, hasta 8 niveles. Todo proceso está en uno, y no cambia.
- **Límites:** memoria e hilos. Lo que gasta un grupo cuenta también para los que lo contienen.
- **Cierre:** termina todos sus procesos y los de sus grupos, y ya no puede empezar nada dentro. Ocurre con `KILL` o **al cerrarse su último
  identificador**: quien arranca programas en un grupo no puede dejarlos olvidados, tampoco si falla.
- Se puede esperar a que esté cerrado y vacío, y preguntar cuánto gasta y cuál es su límite.

## Cómo se cuenta la memoria

| Opción | A favor | En contra |
|---|---|---|
| Apuntar cada objeto al crearlo, con su tamaño | No cambia el montón | Es fácil olvidar uno. Y cuenta mal: un objeto de 16 bytes puede retener un bloque de 16 KiB |
| Solo la memoria que pide el programa, no la que el kernel usa por él | Lo más sencillo | Miles de eventos, mensajes o identificadores agotan la del kernel |
| **Un dueño para cada página, y un montón del kernel para cada grupo** | Se cuenta todo sin tener que acordarse, y con exactitud | 2 bytes por página de RAM, un 0,05 %, y hasta 128 KiB a medio usar en cada grupo |

- Cada grupo tiene una cuenta. Al repartir una página se apunta de quién es, y al liberarla se le descuenta a ese, la libere quien la libere.
- Lo que el kernel reserva mientras atiende a un hilo sale del montón de su grupo: sus objetos, sus mensajes, sus listas. También sus tablas
  de páginas y las pilas de sus hilos. Nadie más comparte esos bloques.
- **Paga quien crea.** Una memoria enviada a otro programa sigue a cargo de quien la pidió. Quien crea algo para otro grupo puede decirlo, si
  tiene permiso para controlarlo.
- Si al cerrar un grupo alguien de fuera conserva algo suyo, eso sigue vivo y cuenta en los grupos que lo contenían hasta que se suelte.

**Si falta memoria**, la llamada devuelve un error, como hasta ahora. El caso difícil era escribir en una página compartida con una copia: no hay
llamada a la que responder. Un programa nativo termina, y su estado dice que fue por eso. Un traductor recibe un aviso propio, distinto de un
fallo, y puede liberar algo y volver a intentarlo. Se descartó reservar de antemano para el peor caso: un proceso grande no podría copiarse
aunque fuera a usar muy poco.

## Cómo se reparte la CPU

Cada grupo que cuelga del primer programa tiene su parte, y todo lo que haya dentro comparte esa. Un grupo compite **como mucho como un hilo en
cada CPU**, tenga los que tenga. Con menos hilos que CPU nada cambia: el reparto sigue siendo por hilos, como en la
[0006](0006-planificador.md).

- Además de lo que ha usado cada hilo, se cuenta lo que ha usado su grupo dividido entre las CPU. Un hilo espera su turno según el mayor de los
  dos, y entre los del mismo grupo, según lo suyo.
- Crear hilos sin parar no sirve de nada: los nuevos heredan lo que ya ha gastado su grupo.
- Los trabajos en segundo plano de un grupo se cuentan aparte, para que no frenen a los normales.

| Descartado | Por qué |
|---|---|
| Limitar solo el número de hilos | Un límite que sirva a un navegador o a un compilador es demasiado para un programa cualquiera |
| Cobrar más caro a los hilos de grupos con muchos | No frena a quien crea hilos que duran un instante: cada uno empieza sin deudas |

## Canales dentro de canales

Un mensaje no se puede enviar si con él un canal quedaría esperando dentro de sí mismo, directamente o a través de otros: nadie podría
recibirlo jamás. Se comprueba solo cuando el mensaje lleva canales. Se descartó buscar esos ciclos al cerrar: habría que parar a todos los que
envían, y la memoria tardaría en volver.

## Lo que se queda el kernel

Para reutilizarlo y sin pasar nunca de lo que hubo en el peor momento: hasta 32 pilas libres, y unos 400 bytes por cada hilo que haya existido a la
vez. No se cuenta a ningún grupo.

## Qué nos haría cambiar de idea

- Que un grupo dentro de otro necesite su propia parte de la CPU: una sesión con todos los programas del usuario. Se añadiría como permiso, no
  para cualquiera.
- Que contar en cada nivel frene a las CPU entre sí. Entonces, cada una apuntaría lo suyo y lo sumaría de vez en cuando.
- Que los programas lleguen a menudo a su límite: ahora sin aviso previo. Entonces, un evento al acercarse.
