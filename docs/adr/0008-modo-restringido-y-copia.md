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

# 0008. Cómo se hacen el modo restringido y la copia de un espacio

Aceptada el 2026-12-30.

Concreta la [0007](0007-interfaz-nativa.md) con lo aprendido en el prototipo de la tarea 16, que está programado y probado en QEMU.
El prototipo expresa sin rodeos las dos primitivas que faltaban por probar.

## Modo restringido: opciones

| Opción | A favor | En contra |
|---|---|---|
| Las mismas tablas de páginas, con lo del traductor marcado como prohibido al entrar | No hay que cambiar de tablas | Hay que cambiar miles de permisos en cada llamada, o depender de funciones que el HP no tiene |
| Un proceso para el traductor y otro para el programa | No hay nada que programar | Dos cambios de hilo por llamada. Ya descartada en la 0007 |
| **Dos raíces de tablas, que comparten todo lo que cuelga de ellas** | Cambiar es una instrucción, y lo que cambia en un espacio se ve en los dos sitios | Cada hilo del traductor necesita una página para su raíz |

## Modo restringido: decisión

- **Nuestros programas ocupan los últimos 512 GiB** de la mitad baja (`UPPER_PART`), una sola entrada de la raíz. Todo lo demás, desde la
  dirección cero, queda libre para programas de otros sistemas, que a veces exigen direcciones concretas.
- El programa ajeno corre con las tablas de su propio espacio, donde el traductor no existe. El traductor corre con otra raíz: su
  entrada lleva a su espacio, y las demás, al del programa.
- `ENTER(espacio, estado)` pasa a ejecutarlo. `estado` tiene los registros, las bases de `FS` y `GS`, y por qué ha vuelto: una llamada, un
  fallo o una interrupción. Solo vuelve por esos tres motivos: el temporizador y los fallos de página que el kernel resuelve no llegan
  al traductor.
- Los registros SSE y AVX se quedan como los deje el último. El traductor no debe usarlos, o tiene que guardarlos.
- **Entre un traductor y su programa no se vacían los predictores de la CPU.** Entre programas distintos, sí. Por eso un traductor no
  debe tener nada que su programa no pueda saber: ni claves, ni datos de otros. Un mismo traductor para varios programas solo vale si
  se fían entre sí, como ya pedía la 0007.

## Copia de un espacio: opciones

| Opción | A favor | En contra |
|---|---|---|
| Cadenas de objetos, como Mach y los BSD | Copiar cuesta lo mismo con cualquier tamaño | Las cadenas crecen al copiar una y otra vez, y acortarlas es una fuente conocida de errores |
| **Una lista de páginas por espacio y una cuenta por página** | No hay cadenas, y se sabe siempre de quién es cada página | Copiar cuesta según el tamaño: hay que recorrer las páginas |
| Compartir también las tablas de páginas | Copiar es casi gratis | Cada cambio tiene que separarlas antes. Se puede añadir después sin tocar la interfaz |

## Copia de un espacio: decisión

- Al poner memoria en un espacio (`MAP`) se dice qué pasa con ella en las copias: se comparte, `COPIED`, `OMITTED` o `ZEROED`. `CLONE`
  crea la copia.
- Una zona `COPIED` tiene su propia lista de páginas. La cuenta de cuántos tienen cada página ocupa 4 bytes por página de RAM, un 0,1 %.
- Tras copiar, nadie puede escribir en las páginas compartidas. El primero que lo intenta provoca un fallo de página, y el kernel le da
  una suya. El último que queda con una página escribe en ella sin copiarla.
- Con varios hilos, el orden es siempre el mismo, para no perder nada de lo escrito ni enseñar una página a quien no debe:
  1. No se copia una página mientras alguna CPU recuerde que podía escribir en ella.
  2. La página nueva se pone sin permiso de escritura hasta que todas olviden la anterior.
  3. La anterior no se libera hasta entonces.
- Una espera en una dirección (futex) sigue siendo válida aunque la página cambie: lo que la identifica es la zona, no la página.
- El kernel también copia antes de escribir en nombre de un programa, por ejemplo al entregar un mensaje.

## Lo que falta, y cuándo

| Qué | Cuándo |
|---|---|
| Decir al traductor que falta memoria para copiar una página | Hecho: [0012](0012-grupos.md) |
| Copiar en el momento lo que use un dispositivo | Con los primeros drivers, fase 2 |
| Devolver la memoria al quitar solo una parte de una zona | Fase 2 |
| Cambiar el tipo o los permisos de una zona que ya existe (`madvise`, `mprotect`) | Fase 7a |
| Copia en un instante exacto si otros hilos escriben a la vez. El traductor tiene que pararlos antes | Fase 7a |
| Programas de 32 bits | Fase 8 |

Interrumpir un programa que solo calcula tarda hasta 3 ms, lo que dura un turno. Copiar una página vacía toda la caché de direcciones de
las CPU que usan ese espacio, y no solo esa dirección. Las dos cosas se pueden mejorar, si las medidas lo piden.

## Qué nos haría cambiar de idea

- Que en el HP `guest call` sea tan cara que las llamadas frecuentes de Linux tengan que ir en el kernel (0002).
- Que `clone` pese en programas reales que se copian mucho, como un shell o un compilador: entonces, compartir también las tablas.
- Que muchos hilos que escriben a la vez tras una copia se esperen unos a otros: entonces, un aviso por página y no por espacio.
