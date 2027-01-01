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

# 0016. Consola y teclado: quién convierte teclas en texto y quién dibuja

Aceptada el 2026-12-31. Concreta lo que la [0013](0013-servicios.md) y la [0014](0014-drivers.md) decidieron: la pantalla y el teclado PS/2
son dispositivos como los demás, los maneja un programa cada uno, y el kernel recupera la pantalla si falla.

```
programa ──texto──▶ consola ──▶ pantalla
         ◀─línea──     ▲ ▲
                 teclas│ │lo que se escribe en el registro
       driver del teclado log
```

## Quién sabe qué letra es cada tecla

| Opción | A favor | En contra |
|---|---|---|
| Cada driver de teclado | La consola solo recibe texto | Cada uno repite la distribución española, y con dos teclados, Mayúsculas en uno no vale para el otro |
| **La consola. El driver solo dice qué teclas bajan y suben** | Una sola distribución y un solo estado, haya los teclados que haya. Si el driver falla, no se pierde | La consola sabe algo más |
| Un servicio aparte | La consola solo dibuja | Un proceso más, para algo que hoy solo usa la consola. El escritorio lo podrá separar en la fase 3 |

- Las teclas llevan **el número que les da USB** ([HID Usage Tables][hut], página 07h). El driver PS/2 traduce los suyos, y el de USB
  (tarea 10) los enviará tal cual.
- **El driver es un cliente de la consola**, no al revés, así que si falla el teclado la consola sigue. Solo acepta teclas de los programas
  que la tabla de `init` llama teclados: ningún otro puede escribir como si fuera una persona.
- La respuesta dice qué luces deben estar encendidas. Bloq Num empieza activado.
- Cuando se va un teclado, sus teclas dejan de estar pulsadas. Si no, un driver que falla con Mayúsculas pulsada la dejaría así.

## Qué hace la distribución española

- Las tildes y los demás acentos (`´`, `` ` ``, `¨`, `^`, `~`) esperan a la letra siguiente. Con espacio sale el acento solo, y con una letra
  que no lo admite, los dos.
- AltGr es la tecla Alt de la derecha, o Ctrl y Alt juntas. Ctrl, Alt o Windows con otra tecla no escriben nada: serán órdenes para otros.
- El bloque numérico escribe `.` como decimal, no `,`: aquí sirve sobre todo para números que lee un programa.
- La `ñ` y la `ç` son teclas; las tildes se componen. Solo se componen las letras que la fuente sabe dibujar.

## Qué puede pedir un programa

| Petición | Respuesta |
|---|---|
| Escribir un texto | Que ya está |
| Leer, con un texto de hasta 128 bytes para mostrar antes | Una línea entera, de hasta 1000 letras, cuando alguien pulse Intro |

- La línea se puede corregir hasta entonces, con las flechas, Inicio, Fin, Suprimir y Retroceso.
- **Si varios programas quieren leer, cada línea es para el que más lleva esperando.** Lo que se teclea antes de que nadie pregunte se guarda,
  hasta unas mil letras. Si no cabe, Intro no hace nada.
- Un programa que deja de esperar cierra su conexión, y la línea es para el siguiente. No se pierde ninguna.
- Lo que se está tecleando sale siempre al final, debajo de lo demás. El registro sale en un color más apagado, en directo, y nunca comparte
  línea con lo que dicen los programas.
- Se dibuja solo lo que ha cambiado, y nunca se lee de la pantalla: leer de ella es muy lento.

## La pantalla y el fallo del kernel

- Hasta que la consola arranca, dibuja el kernel. Desde entonces el kernel no la toca, pero sigue apuntando lo que habría en ella.
- **Si la consola termina o falla, el kernel vuelve a mostrar lo suyo en el acto.** La siguiente consola lee el registro desde el
  principio, así que lo recupera. Lo que habían escrito los programas se pierde de la pantalla.
- **Si falla el kernel, dibuja encima sin pedírselo a nadie:** panel rojo y códigos QR, como hasta ahora. Las demás CPU ya están paradas, así
  que la consola no puede tapar el informe.
- En un equipo sin pantalla, la consola no arranca y el resto sigue igual.

## El teclado PS/2

- El kernel solo lo ofrece si las tablas ACPI dicen que existe y si su aviso llega como en los primeros PC. Los que avisan de otra forma,
  algo que la norma permite, quedan sin usar, y el registro lo dice.
- **Los puertos del controlador sirven también para reiniciar el equipo o poner una contraseña al teclado.** El kernel solo deja pasar seis
  órdenes, las que tratan de sus dos conectores. Están en el [manual de IBM][ibm] que lo describe. El panel táctil necesitará una más.
- Su aviso no llega como un mensaje, sino a través del I/O APIC. Si la IOMMU comprueba las interrupciones, este pasa también por ella, con el
  identificador que da la tabla ACPI DMAR. Sin ese identificador, el driver no puede usarlo, y el registro lo dice.
- El driver configura el controlador desde el principio, sin fiarse de cómo lo dejó el firmware ni el driver anterior. Un teclado que no
  responde a las órdenes, como la de las luces, se usa igual.

## El registro, en directo

- Hay una llamada nueva, `READ_LOG`, que lee el registro del kernel desde donde se le diga. Hace falta el permiso `Machine`, que solo tienen
  `init` y `log`.
- La consola pide a `log` «lo que venga después de aquí», y `log` responde una vez, cuando hay algo. Así, una consola lenta nunca tiene más de
  un trozo por leer, y nadie la espera. Solo ella puede pedirlo: ahí está lo que dicen todos los programas.
- `init` escribe en el registro del kernel sin pasar por `log`, porque nunca espera a otro programa. Después avisa a `log` con un evento,
  `NEWS`, que no se acumula por muchas veces que avise. Hasta la tarea 10 no lo hacía, y lo que decía `init` no salía en la consola hasta
  que hablaba otro programa: se notó al desconectar un teclado USB.

## Qué está hecho

Todo lo anterior. En QEMU, una prueba teclea con las teclas que usaría una persona («¿El pingüino añora a su cigüeña, según José?»,
mayúsculas con tilde, `@`, `€`, correcciones en medio de la línea) y comprueba lo que recibe el programa y lo que se ve en la pantalla. Otra
hace fallar el teclado y la consola mientras alguien escribe. El controlador se prueba además con uno simulado que exige lo que QEMU
perdona: el orden de las órdenes y esperar antes de cada una.

Desde la tarea 10, la consola también recibe teclas de los teclados USB: [0018](0018-usb.md).

**Nada de esto se ha probado en hardware real.**

## Límites conocidos

- Una sola distribución, la española de España. Cambiarla exigirá ajustes, en la fase 3.
- Lo que escribe el kernel por su cuenta, sin que hable ningún programa, sale en la consola con la siguiente línea de un programa.
- Si la consola tarda más de un segundo en responder, las teclas de ese momento se pierden.
- Sin historial ni forma de volver hacia arriba.
- QEMU no comprueba de quién viene el aviso del teclado cuando pasa por la IOMMU, ni rechaza el formato antiguo. Esas dos partes están
  escritas según el manual, pero no se han visto funcionar.
- QEMU no imita la lentitud de una pantalla de verdad. Lo rápido que se dibuja se verá en los portátiles.

## Qué nos haría cambiar de idea

- Que el escritorio (fase 3) necesite las teclas para algo más que líneas de texto: entonces la distribución saldrá de la consola a un
  servicio propio.
- Que dibujar en el Lenovo sea lento: entonces, guardar una copia en la RAM y copiar por bloques.

[hut]: https://usb.org/sites/default/files/hut1_5.pdf
[ibm]: https://bitsavers.trailing-edge.com/pdf/ibm/pc/ps2/84F9735_PS2_Hardware_Interface_Technical_Reference_Common_Interfaces_Oct90.pdf
