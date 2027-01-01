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

# 0017. Intérprete de órdenes: quién arranca, quién termina y quién reinicia

Aceptada el 2026-12-31. Concreta dos cosas que la [0013](0013-servicios.md) dejó para esta tarea: que un programa arranque otros con parte
de lo suyo, y que alguien que no sea `init` pueda terminar programas y reiniciar.

```
persona ──línea──▶ shell ──pregunta──▶ init: qué hay en marcha, terminar, reiniciar
                     │
                     └──arranca──▶ measure ──arranca──▶ su pareja
                                      └── escribe en log con el permiso de shell
```

## Qué es `shell`

- Un programa más de la tabla de `init`, **no un servicio**: no atiende a nadie, y si falla, arranca otro. El sistema sigue en marcha
  mientras esté él. Si termina porque no hay consola, solo quedan servicios, e `init` los cierra y lo dice, como hasta ahora.
- Entiende siete órdenes, en español, con mayúsculas o sin ellas: `ayuda`, `programas`, `terminar NOMBRE`, `memoria`,
  `dispositivos`, `medir` y `reiniciar`. Lo que no entiende, lo explica.
- Lo que se entiende está separado de cómo se dice: los textos están en un solo archivo. Otro idioma será otro archivo como ese.
- Lo que él ha arrancado sale en la misma lista que lo demás, y se termina igual.

## Cómo se reinicia el equipo

| Opción | A favor | En contra |
|---|---|---|
| Una llamada que reinicia, con el permiso `Machine` | La puede usar quien la necesite | Quien la tenga puede apagar de golpe, sin que nadie guarde lo suyo |
| **`init` termina con un número que lo pide** | Solo hay una forma: `init` cierra todo en orden y sale. No hay ningún permiso que dar ni que robar | Ningún otro programa puede hacerlo, ni en una emergencia |

- **Terminar en orden es lo que protegerá los datos.** Cuando haya archivos, cada servicio guardará los suyos cuando `init` le pida que
  cierre.
- Si `init` falla, el kernel lo trata como un fallo suyo, igual que antes: no se reinicia como si no pasara nada.

## Cómo se le piden cosas a `init`

- Un canal para cada programa de la tabla que tenga permiso (`asks_init`). Hoy solo lo tiene `shell`. No es una puerta porque detrás nunca
  habrá otro `init`.
- **Una pregunta en cada vuelta de `init`**, así que nadie puede tenerlo ocupado y dejar sin vigilar a los demás. Lo que no entiende, lo
  rechaza. Una respuesta que no cabe se pierde; `init` nunca espera a quien pregunta.
- **Terminar un programa no cuenta como un fallo.** Si alguien lo necesita, arranca otra vez en el acto. Con `terminar log` se reinicia el
  servicio, y nadie nota más que una pausa.
- Los que ve son los de la tabla. Lo que cada uno haya arrancado cuenta en su memoria y sus hilos, pero solo él sabe qué es.

## Cómo da un programa parte de lo suyo

Las puertas nacen con dos lados, y el del servicio solo lo podía dar `init`. Ahora puede también un cliente:

| Opción | A favor | En contra |
|---|---|---|
| Copiar su propia puerta | No hay que hacer nada | El servicio cree que los dos son el mismo: lo que haga uno lo paga el otro, y la consola o el registro no saben quién habla |
| Pedírselo a `init` | Un solo sitio decide | `init` tendría que saber de programas que no son suyos |
| **Presentarlo por la propia conexión** | El servicio sabe quién es y quién responde por él, e `init` no interviene | El servicio tiene algo más que entender. Lo hace la biblioteca, así que ninguno lo repite |

- El servicio lo llama `shell/measure`. En un nombre no puede haber `/`, así que **nadie puede hacerse pasar por otro**. Lo que un servicio
  reserva a uno de la tabla, como seguir el registro o enviar teclas, no vale para un presentado aunque se llame igual.
- **Quien presenta guarda el lado del servicio.** Si el servicio falla, se lo presenta al siguiente, y quien lo usa solo ve una respuesta
  perdida, como cualquier otro.
- Un presentado puede presentar a otros. Todos cuentan para el de la tabla del que vienen: seis como mucho, y doce entre todos. Las puertas
  de la tabla de `init` caben siempre; por eso no puede tener más de 20 programas, y se comprueba al compilar.
- Si no cabe, el servicio devuelve la presentación, y el que la hizo cierra la puerta. El programa ve que ese servicio no está.
- Lo que un programa arranca cuenta en su límite de memoria y de hilos, y **termina con él**, porque su grupo está dentro (ADR
  [0012](0012-grupos.md)).

## Medir es una orden

- `measure` ya no se ejecuta en cada arranque. Lo arranca `shell`, y él arranca al otro programa que necesita para medir los mensajes.
- Medir dentro de un grupo que está dentro de otro no cambia las cifras: [`rendimiento/`](../rendimiento/README.md) explica cómo se
  comprobó.

## Lo que cambia en la consola

- Antes de atender a nadie, muestra lo que ya había en el registro, con un segundo como mucho. Si no, el saludo de un programa podía quedar
  por encima de la pantalla antes de que nadie lo leyera.
- `shell` pide la línea siguiente cuando ha respondido a la anterior. Así la respuesta sale siempre debajo de su orden, también si se
  teclean varias seguidas.

## Qué está hecho

Todo lo anterior. En QEMU, las pruebas teclean las órdenes y leen la respuesta en la pantalla, en un equipo sin puerto serie. Otra comprueba
que el equipo se reinicia de verdad y vuelve a arrancar.

**Nada de esto se ha probado en hardware real.**

## Límites conocidos

- `medir` y sus cifras salen del programa `measure`; cualquier otro que se quiera arrancar necesita su orden en `shell`. Arrancar programas
  del disco será cosa de la fase 3, cuando haya archivos.
- Sin historial de órdenes, sin completar nombres y sin unir órdenes.
- `terminar` no pide confirmación. No se pierde nada mientras ningún programa tenga datos que guardar: **habrá que revisarlo en la tarea
  17**.
- Sin un teclado que funcione, nadie puede pedir el reinicio. En el Lenovo, el de la prueba 2 será el propio del portátil.
- Un programa con permiso para preguntar a `init` puede terminar cualquiera de la tabla, no solo algunos.

## Qué nos haría cambiar de idea

- Que haya que reiniciar o apagar aunque `init` esté atascado: entonces, un permiso aparte para uno solo.
- Que el escritorio necesite saber cuándo cambia algo, en vez de preguntar: entonces, `init` avisará.
