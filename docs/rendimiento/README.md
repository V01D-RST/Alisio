# Historial de rendimiento

Un archivo por equipo. **Las cifras de QEMU no dicen lo rápido que es Alisio**: sirven para ver si un cambio lo empeora mucho. Los
objetivos de [SPEC.md](../SPEC.md) se comprueban solo con las de los portátiles.

| Archivo | Equipo |
|---|---|
| `qemu-tcg.csv` | QEMU sin aceleración, en la nube. Cada instrucción se imita con otras: solo valen las diferencias grandes. |
| `qemu-kvm.csv` | QEMU con KVM, en CI. Las instrucciones son de verdad, pero avisar a otra CPU o entrar en la máquina virtual cuesta más que en un portátil. |
| `hp.csv`, `lenovo.csv`, `msi.csv` | Los portátiles. Todavía no hay ninguno. |

## Añadir cifras

```sh
cargo xtask measure                     # arranca la imagen publicada tres veces en QEMU y guarda la mejor cifra de cada cosa
cargo xtask measure lenovo foto.txt     # guarda lo que un arranque escribió: las líneas con `measured:` y la primera del kernel
```

Las dos comparan la fila nueva con la última de la misma CPU. CI hace lo primero en cada pull request y enseña el resultado, pero no lo
guarda ni falla por él: los equipos de CI cambian. Su registro se guarda a mano con `cargo xtask measure qemu-kvm registro.txt`.

## Qué es cada columna

El kernel y el programa `measure` las escriben en cada arranque. De cada operación se toma la media de un grupo de repeticiones que dura
medio milisegundo, y de 20 grupos, el más rápido: a los otros los ha molestado algo.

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
| `thread lock`, `wait lock` | Cuánto han esperado en total las CPU por esos dos candados del kernel durante el arranque. |

Las unidades son microsegundos (`us`) y nanosegundos (`ns`). Una casilla vacía es algo que esa versión no medía.

## Qué dicen hasta ahora

Solo hay cifras de QEMU, así que esto es provisional:

- Con KVM y 2 CPU, una llamada de un programa ajeno cuesta casi 5 veces una nuestra (1,5 µs frente a 0,3 µs). Decidirá el HP, donde
  cada llamada cuesta más: ver la [0008](../adr/0008-modo-restringido-y-copia.md).
- Con todas las CPU cambiando de hilo a la vez, cada cambio tarda un 16 % más. Con 2 CPU, el candado único no pesa mucho. Con las 16 del
  Lenovo puede ser distinto: ver la [0006](../adr/0006-planificador.md).
