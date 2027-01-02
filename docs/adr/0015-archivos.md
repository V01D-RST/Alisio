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

# 0015. Archivos: cómo se nombran, quién los ve y qué se garantiza

Aceptada el 2026-12-30. Es un diseño: no hay nada programado ni medido, salvo donde se dice.

Trata de lo que ven los programas. El formato en el disco es la tarea 14, que también necesita aprobación. Los servicios de archivos se
encuentran como dice la [0013](0013-servicios.md), y quién puede escribir en cada disco lo dice la [0014](0014-drivers.md).

## Cómo se nombra un archivo

**Con una carpeta que te han dado y un camino desde ella**: `files` y `cartas/enero.txt`. No hay un árbol global ni letras de unidad para
los programas nativos.

- Desde una carpeta no se puede salir: `..` y los caminos que empiezan por `/` dan error. Un programa que recibe una carpeta para leer no
  puede escribir en ella ni saber qué hay fuera.
- Se separa con `/`. Un nombre es texto UTF-8 válido, sin `/` ni el carácter cero. Cuánto puede medir se decide con el formato.
- Los enlaces se guardan como un texto. El servicio de archivos no los sigue: los sigue la biblioteca, con lo que el programa ya puede ver.
- **La consola**, y luego el explorador, son los únicos que ven todas las particiones, cada una como una carpeta. A lo que arrancan le dan
  una parte. Así, el explorador podrá dar a un programa ajeno solo el archivo que el usuario ha elegido.

Los programas de otros sistemas ven lo que esperan, porque su traductor lo construye encima: `/usr` y `..` en Linux, `C:\` en Windows.
También se ocupará él de los permisos de Linux, que se guardarán con cada archivo, pero no deciden quién entra.

## Mayúsculas y minúsculas

| Opción | A favor | En contra |
|---|---|---|
| Siempre distintas, como Linux | Sencillo y rápido | Los programas de Windows fallan, y `Notas.txt` y `notas.txt` juntos confunden |
| Siempre iguales, como Windows | Lo que espera quien viene de Windows | Algunos proyectos de Linux tienen los dos nombres en la misma carpeta |
| **Lo dice cada carpeta** | Sirve para los dos | Hay que decidirlo al crearla |

Es lo que hacen [NTFS][ntfs] y [ext4][ext4]. En las carpetas normales, `Notas.txt` y `notas.txt` son el mismo archivo, y el nombre se
conserva como se escribió. Tampoco se distinguen las dos formas de guardar una `ñ` o una tilde, que hoy hacen que un archivo venido de un
Mac parezca repetido. Las carpetas de los programas de Linux sí distinguen, y una carpeta nueva hereda lo de la que la contiene.

Hacen falta las tablas de Unicode, que son datos de terceros: la tarea 14 pedirá permiso y dirá su licencia.

## Abrir y compartir

- Un archivo abierto es un número dentro de la conexión con el servicio, no un objeto del kernel: abrir miles es barato.
- Para dar un archivo o una carpeta a otro programa, se le pide al servicio una puerta que solo lleva ahí, con los permisos que se quieran,
  nunca más de los propios.

## Lo leído se queda en memoria

La [0001](0001-kernel-hibrido.md) deja la caché de archivos en el kernel. La cifra que lo justifica es del Lenovo: una llamada tarda 0,1 µs,
y preguntar a otro proceso, entre 4,7 y 7,1 µs.

| Opción | A favor | En contra |
|---|---|---|
| La caché, en el servicio de archivos | El kernel no sabe nada de archivos | Leer algo que ya está en memoria cuesta una ida y vuelta |
| Todo el sistema de archivos, en el kernel | Lo más rápido | Un fallo al leer un USB estropeado tumbaría el equipo |
| **El kernel guarda las páginas, y el servicio las rellena** | Lo que ya está en memoria se lee con una llamada, sin cambiar de proceso | Una pieza nueva en el kernel, y delicada |

- El contenido de un archivo abierto es un `Memory` que empieza vacío. Al leer una página que falta, el kernel se la pide al servicio, que
  la trae del disco, **comprueba su suma de verificación** y la entrega. Es la idea del [paginador de Fuchsia][pager]. No se usa su código.
- **Leer** es una llamada que copia de ahí, y si el disco falla da un error. Mapear el archivo también se puede, pero entonces un fallo del
  disco termina el programa: no hay llamada a la que responder. La biblioteca solo lo hará con el código de los programas.
- **Escribir** pasa siempre por el servicio, por el anillo. Así puede decir que no queda sitio antes de aceptar los datos. Escribir en un
  archivo mapeado, que piden algunos programas de Linux y de Windows, se añadirá con ellos.
- Las páginas que ya están en el disco no cuentan a nadie: si falta memoria, el kernel las tira empezando por las que hace más que no se
  usan. Las que aún no se han guardado cuentan para el servicio y tienen un límite: quien escribe más rápido que el disco, espera.

## Qué se garantiza

La primera prioridad es no perder datos, así que es una promesa corta que se pueda comprobar en la tarea 15, cortando la energía en cada
escritura posible:

| Qué | Garantía |
|---|---|
| `sync` termina bien | Lo escrito hasta entonces está en el disco, también si se corta la luz en ese instante |
| Sin `sync` | Empieza a guardarse en menos de 5 s. Un corte puede perder lo último, pero nunca estropea lo anterior |
| Guardar un archivo entero, como hace un editor | Una sola operación: después de un corte está el viejo o el nuevo, nunca una mezcla |
| Un error al guardar más tarde | No se calla: lo devuelven `sync` y el cierre, y queda en el registro |
| Un byte cambiado en el disco | Leerlo da un error, nunca datos falsos |

- Todo esto vale si el disco dice la verdad cuando confirma que ha guardado algo. Si un USB no lo hace, no hay forma de evitarlo, solo de
  detectarlo después.
- **FAT32 no da para tanto:** un corte en mal momento puede estropear algo ya guardado, y un byte cambiado no se nota. Solo se usa en la
  partición de arranque y en los USB de otros sistemas. Los archivos del usuario van en la segunda partición, con nuestro formato.
- **Si el servicio de archivos falla, es como un corte de luz**: se vuelve a montar y vale la misma tabla. Los archivos abiertos dan error,
  y hay que abrirlos otra vez.
- **Si falla el driver del disco**, el servicio sigue vivo: no olvida lo escrito hasta que el disco confirma que lo tiene, y con el driver
  nuevo lo repite.
- Al desconectar un USB sin avisar, lo que no se había guardado se pierde, y se dice.

## Un proceso por partición

| Opción | A favor | En contra |
|---|---|---|
| Un servicio para todas | Menos memoria | Un USB estropeado que lo haga fallar se lleva también los archivos del usuario |
| **Uno por partición** | Cada fallo se queda en la suya | Un proceso más por cada una |

`init` arranca el de cada partición cuando el driver del disco le avisa de ella ([0014](0014-drivers.md)), con una puerta que solo llega
ahí. La consola le pregunta a `init` qué hay, y así se entera de lo que se conecta y desconecta.

Todo lo que hace falta para leer un disco, el driver y el sistema de archivos, está ya en memoria al arrancar, porque lo carga el cargador.

## Queda abierto

- Bloqueos de archivos y avisos de cambios: los necesitan el explorador (fase 3), Linux (7a) y Windows (8). Son peticiones nuevas al
  servicio, no cambian lo anterior.
- Qué carpetas recibe una aplicación instalada: fase 3, con los permisos a la vista.

## Qué nos haría cambiar de idea

- Que rellenar páginas desde fuera del kernel dé errores difíciles de acotar. Entonces la caché iría en el servicio, y los programas la
  mapearían para leer.
- Que en el HP, leer un archivo que ya está en memoria salga mucho más caro que en Windows.

[ntfs]: https://learn.microsoft.com/en-us/windows/wsl/case-sensitivity
[ext4]: https://docs.kernel.org/admin-guide/ext4.html
[pager]: https://fuchsia.dev/fuchsia-src/contribute/governance/rfcs/0226_zircon_pager_writeback
