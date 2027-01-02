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

# 0011. El registro sale también en la pantalla, como códigos QR

Aceptada el 2026-12-30. Concreta la [0004](0004-arranque-y-diagnostico.md), que ya preveía el código QR.

En el Lenovo, el registro no llegó al arranque siguiente ([resultado](../pruebas/01-lenovo-resultado.md)). Mientras no haya un driver
que escriba en el USB, hace falta otra forma de sacarlo entero.

## Opciones

| Opción | A favor | En contra |
|---|---|---|
| **Varios códigos con el texto tal cual** | Los lee cualquier móvil, y el texto se puede pegar en un mensaje | Tres códigos para un registro normal, y hay que juntarlos |
| Un código con el texto comprimido | Uno solo, o dos | El móvil enseña algo ilegible: hace falta un programa nuestro. Más código en el momento más delicado |
| Un código animado, con partes que cambian | Cabe todo | Ningún móvil lo lee sin una aplicación especial |
| Solo la foto | Nada que hacer | En la pantalla caben unas 35 líneas, y hay que copiarlas a mano |

## Decisión

**En la pantalla**, al fallar y al terminar un arranque con `report=always`:
- Arriba queda el informe del fallo o el final del registro. Debajo, los códigos con el registro entero.
- Cada código es texto: una línea como `Alisio log 1/3` y su parte del registro. Las partes, unidas, dan el registro exacto.
- Se buscan pocos códigos, con puntos grandes y no demasiado densos. Si no cabe todo, falta lo más antiguo y el código dice cuánto.
- El codificador es nuestro (`kernel/core/src/qr.rs`), escrito desde la norma ISO/IEC 18004, y solo hace lo que se usa: bytes, corrección
  mínima (en una pantalla no hay manchas) y tamaños grandes. No reserva memoria.
- La norma pide elegir el mejor de ocho patrones. Se usa siempre el primero: ver las medidas.
- Si dibujarlos falla, el equipo se reinicia igual y el cargador guarda el registro.

**En la RAM**, por si el reinicio la conserva:
- El registro se copia en cinco sitios al terminar, en vez de estar en uno. Basta con que quede uno intacto.
- Si el firmware pide reiniciar cortando la corriente (`0Eh` en el puerto `CF9h`), se prueba antes el reinicio que no la corta (`06h`). Los
  dos están en la hoja de datos del chipset del Lenovo, Intel 648364, tabla 63.
- El cargador dice cómo ha encontrado cada sitio, y si alguien ha pedido al firmware que borre la RAM. Windows puede pedirlo, con una
  variable UEFI que el cargador solo lee: sigue sin tener la función de escribir variables.

## Medidas

Con fotos **simuladas**: inclinadas, borrosas, con ruido, con la rejilla de los píxeles y comprimidas. La tabla dice cuántas leyó `zbar` de
las 12 de cada casilla. Otro lector, `zxing`, las leyó todas.

| Puntos por lado | 2 píxeles | 3 | 4 | 5 | 6 |
|---|---:|---:|---:|---:|---:|
| 57 | 10 | 12 | 12 | 12 | 11 |
| 77 | 3 | 12 | 8 | 10 | 10 |
| 97 | 7 | 8 | 7 | 6 | 10 |
| 117 | 3 | 7 | 10 | 5 | 7 |
| 137 | 5 | 6 | 7 | 5 | 5 |
| 157 | 5 | 4 | 7 | 2 | 4 |
| 177 | 3 | 4 | 0 | 5 | 7 |

- Lo que más cuenta es la densidad, así que hasta 117 puntos por lado se prefieren antes que ahorrar un código. Pasar de 4 píxeles por
  punto casi no ayuda.
- Con registros de verdad, ninguno de los ocho patrones se leyó mejor que los demás, ni tampoco el que elegiría la norma.
- Falta lo que importa: leerlos con un móvil en la pantalla del Lenovo.

## Qué nos haría cambiar de idea

- Que un móvil no los lea bien en el Lenovo: menos texto en cada código, o comprimirlo.
- Que el registro se pueda escribir en el USB sin reiniciar (tarea 11 de la fase 2): los códigos quedarían solo para cuando el USB falle.
