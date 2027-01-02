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

# 0019. Almacenamiento USB: quién puede escribir y cómo se guarda el registro

Aceptada el 2026-12-31. Concreta la parte de discos de la [0014](0014-drivers.md) para el primero que usamos, el USB del que arranca el
sistema, y cumple la garantía que ya estaba aprobada en la [0015](0015-archivos.md): un corte de luz puede llevarse los últimos segundos,
nunca lo que ya estaba guardado.

```
 log ◀──sigue el registro── log-saver ──puerta de escritura (se la da init)──▶ usb-storage ──▶ usb ──▶ USB
                                 └────────────── su memoria, prestada al controlador ──────────────────┘
```

## Quién puede escribir

| Opción | A favor | En contra |
|---|---|---|
| Que el driver mire de qué partición se arrancó y rechace lo demás | Todo en un sitio | Cada driver ve solo su USB: no puede saber si hay otro igual |
| Que quien escribe pregunte antes si puede | Sencillo | Si se equivoca o no pregunta, escribe |
| **Dos puertas por partición, una para leer y otra que además escribe. `init` decide quién recibe la segunda** | Quien no la tiene no puede escribir ni por error | `init` tiene que guardar una puerta más por partición |

- El driver da a `init` las dos puertas de cada partición. Lo que llega por la de lectura para escribir se rechaza sin tocar el disco.
- El cargador dice al kernel de qué partición arrancó: número, identificador, principio y tamaño. Solo lo dice si es de un USB. Con
  cualquier otro disco, nadie puede escribir.
- **`init` decide una sola vez**, cuando `usb` y los drivers de disco le han dicho todo lo que estaba conectado al arrancar:

| Particiones iguales a la del arranque | Qué pasa |
|---|---|
| Una | Su puerta de escritura es para `log-saver`, y para nadie más |
| Dos o más | Nadie escribe en ninguna, y el registro lo dice: una puede ser copia de la otra |
| Ninguna | Nadie escribe, y el registro lo dice |

- Un USB que se conecta más tarde no puede ser el del arranque, aunque sea igual. Tampoco vuelve a serlo el que se desconecta: hasta el
  siguiente arranque no se escribe más.
- Si falla `usb-storage` y arranca otro, el USB no se ha movido, así que conserva el permiso.

## Por dónde van los datos

**La memoria del cliente se presta al controlador, sin copiarla por el camino.** `log-saver` presta una página a `usb-storage`, y este a
`usb`, que la presta al controlador con la IOMMU. Ninguno de los dos la mapea. Se devuelve cuando el controlador ha dejado de usarla, no
antes, aunque el cliente falle.

**Los anillos de la [0013](0013-servicios.md) pasan a la tarea 12.** Allí estaban previstos para «el primer disco». Pero un USB de los que
usamos atiende las órdenes de una en una, y cada una tarda bastante más que un mensaje: un anillo no ahorraría nada. El primero que puede
con muchas a la vez es el NVMe, y con él se podrán medir.

## Qué USB se entienden

Los que hablan [Bulk-Only][bot] con órdenes SCSI, que son casi todos, con sectores de 512 bytes y tabla de particiones GPT. Los demás no se
usan y el registro dice por qué. Si una orden falla, se intenta recuperar el dispositivo como manda la norma y se repite.

Un USB puede mentir sobre su tamaño o su tabla de particiones. Todo se comprueba antes de usarlo, y las pruebas usan uno simulado que miente.

## Cómo se guarda el registro

Lo hace un programa aparte, `log-saver`. La 0013 decía que lo haría `log`, pero así `log` no depende de que un USB responda: si el disco se
atasca, los demás programas siguen escribiendo en el registro.

- Un archivo nuevo en cada arranque: `\ALISIO\LOGS\LOG001.TXT`, `LOG002.TXT`… Nunca se sustituye ni se borra uno anterior.
- Guarda como mucho una vez por segundo, y solo si hay algo nuevo. Cada vez espera a que el USB confirme que está a salvo.
- Cuando `log-saver` termina en orden, la última línea del archivo lo dice. **Si falta en el último archivo, el equipo se apagó, se colgó o
  perdió el USB.** Lo que otros programas digan después ya no se guarda.
- Si el USB falla tres veces seguidas, lo dice y no insiste. El sistema sigue.

El cargador sigue guardando el informe de un fallo del kernel (`CRASH01.TXT`), que `log-saver` no puede ver.

## Escribir en FAT32 sin riesgo

FAT32 no tiene ninguna protección contra un corte de luz: si se pierde un sector de su tabla, se pierden los archivos que tenía ahí. Y en
esa partición está el propio sistema.

| Opción | A favor | En contra |
|---|---|---|
| Usar una biblioteca existente | Menos trabajo | Escriben en cualquier hueco de la tabla, también junto a los archivos del sistema |
| Reservar los archivos al crear el USB | No se toca la tabla | Tamaño y número fijos |
| **Escribir solo lo mínimo, en un orden pensado** (`libs/fat`) | Nada de lo que hace falta para arrancar se vuelve a escribir | Solo sirve para añadir archivos en una carpeta |

- **Un archivo nuevo empieza en un sector de la tabla que no es de nadie.** Los sectores de la tabla donde están los archivos del sistema no
  se tocan nunca.
- **Primero el contenido y la tabla, después la entrada del archivo**, con una confirmación del USB entre medias. En cualquier instante, lo
  que se puede leer está completo.
- La carpeta `LOGS` se crea con la imagen, con sitio para los 999 archivos, así que no crece.
- Si en el volumen hay algo que no se entiende o que no cuadra, no se escribe.

Las pruebas cortan la luz en momentos al azar, más de 2600 veces, y dejan escrita una parte cualquiera de lo que el USB no había confirmado. Otro
programa muy simple lee después el volumen. `fsck.fat` y `mtools`, que no son nuestros, comprueban los casos sin cortes.

## Qué está hecho

Todo lo anterior, en la tarea 11. En QEMU, con cada disco comprobado byte a byte al acabar:

- Se para la máquina sin avisar y el registro está en el USB.
- Con otros dos USB conectados que también tienen un Alisio, solo cambia el del arranque.
- Con dos USB idénticos no cambia ninguno, tampoco si el sistema arrancó de un disco interno igual que el USB.
- Se conecta más tarde un USB idéntico, se quita el del arranque y se vuelve a poner: nadie escribe más.
- Un programa que pide escribir por la puerta de lectura no lo consigue.

**Nada de esto se ha probado en hardware real.**

## Límites conocidos

- Cada archivo tiene como mucho 1 MiB, y se dejan siempre 4 MiB libres. Con 999 archivos o sin sitio no se guarda nada más, y el registro lo
  dice: hay que borrar los antiguos desde otro equipo.
- **El orden depende de que el USB no mienta al confirmar**, y de que un corte de luz no estropee sectores que no se estaban escribiendo.
  Algunos USB baratos no lo cumplen, y desde aquí no se puede saber.
- Un corte de luz puede dejar unos pocos KiB ocupados que no son de ningún archivo. Windows y `fsck.fat` los recuperan.
- Los archivos llevan la fecha 1-1-1980: el sistema todavía no sabe qué día es.
- **Se empieza a guardar 2 o 3 segundos después de arrancar**, cuando ya se sabe qué USB hay. Entonces se guarda todo desde el principio,
  pero si el equipo se apaga o se reinicia antes, ese arranque no deja archivo.
- Un USB que aparece y desaparece cada menos de dos segundos retrasa la decisión de `init` mientras lo haga.
- Si alguien cambia un USB por una copia exacta en los segundos que pasan entre el cargador y `usb`, no se nota.
- Un USB que se atasca puede dejar parada hasta 30 s cada orden suya. No afecta a los demás dispositivos.
- Un lector de tarjetas vacío no funciona hasta que se desconecta y se conecta con la tarjeta puesta.
- Hasta 15 particiones por disco, y solo se lee la copia principal de la tabla.

## Qué nos haría cambiar de idea

- Que haya que escribir más cosas en la partición de arranque, por ejemplo para actualizar el sistema. Entonces habrá que decidir cómo hacerlo
  sin que un corte de luz impida arrancar.
- Un USB real que no admita alguna de las órdenes que usamos. Hoy no se rodea ningún defecto: solo se cumple la norma.

[bot]: https://www.usb.org/sites/default/files/usbmassbulk_10.pdf
