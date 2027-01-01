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

# 0014. Drivers: qué recibe cada uno y cómo se le frena

Aceptada el 2026-12-30. Lo que ya está programado se dice en [Qué está hecho](#qué-está-hecho).

Concreta la [0001](0001-kernel-hibrido.md), que saca los drivers del kernel. Un driver es un servicio más: se arranca, se vigila y se habla
con él como dice la [0013](0013-servicios.md).

## El problema

Un driver le da órdenes a un dispositivo, y muchos dispositivos leen y escriben en la RAM por su cuenta. Con una dirección equivocada, un
driver que no puede tocar la memoria de los demás consigue que lo haga su dispositivo. Sacar los drivers del kernel no sirve de mucho si no
se frena también eso.

## Quién conoce los dispositivos

| Opción | A favor | En contra |
|---|---|---|
| Un proceso que maneja todo el bus PCIe | Menos código en el kernel | Quien configura el bus puede mover un dispositivo encima de la memoria de otro, o hacer que sus avisos escriban donde sea. Habría que fiarse de él tanto como del kernel |
| Cada driver configura el suyo | Lo más sencillo | Lo mismo, con cada driver |
| **El kernel lee la lista y hace él los pocos cambios necesarios** | Ningún driver puede tocar lo peligroso | Algo más de código en el kernel |

- El kernel recorre el bus al arrancar y deja cada dispositivo donde lo puso el firmware. No activa nada que no tenga driver.
- `init` recibe `Machine`, con el que obtiene un `Device` por dispositivo. En su tabla busca qué programa lleva cada tipo o cada modelo, y
  le da ese `Device` al arrancarlo. **Un driver no puede ver ni pedir otro dispositivo.**
- Con lo que no es PCIe, igual: el teclado PS/2 y la pantalla que deja el firmware son también un `Device`. La pantalla la lleva la consola,
  pero si el kernel falla dibuja encima sin pedírsela a nadie.

## Qué puede hacer un driver con su `Device`

| Qué | Cómo | Qué no puede |
|---|---|---|
| Saber qué es | Leer su configuración: fabricante, modelo, tipo y funciones | Escribirla. Encenderlo, reiniciarlo y lo que haga falta más adelante son llamadas, en una lista cerrada |
| Usar sus registros | Cada zona de registros es un `Memory` sin caché, que se mapea como cualquier otro | Dársela a otro programa, ver la tabla de sus interrupciones, ni usar una página que comparta con otro dispositivo |
| Usar puertos antiguos | Una llamada por cada lectura o escritura. El teclado es lento: no se nota | Tocar un puerto que no sea suyo |
| Recibir avisos | Un `Interrupt` por cada uno, al que se espera como a un evento | Elegir a dónde llegan |
| Que el dispositivo use la RAM | Prestarle un `Memory` suyo, para leer, para escribir o para ambas cosas | Darle una dirección de memoria que no sea suya, si hay IOMMU |

La especificación de PCIe pide que la tabla de interrupciones no comparta página con otros registros, pero [no todos lo cumplen][msix], y
uno de ellos es un Wi-Fi de Intel. A esos solo se les dará la página si la IOMMU comprueba de qué dispositivo viene cada interrupción.

## Prestar memoria a un dispositivo

- La llamada dice qué dirección debe usar el dispositivo para cada página. **El driver no supone nada más**: ni que sea la dirección física,
  ni que las páginas vayan seguidas. El mismo driver sirve con IOMMU y sin ella.
- Mientras esté prestada, esa memoria no se libera aunque todos la cierren. Si se copia el espacio de un programa, esa parte se copia en el
  momento, como pedía la [0007](0007-interfaz-nativa.md).
- **Con IOMMU**, cada dispositivo ve solo lo que le han prestado. Si intenta usar otra cosa, la IOMMU lo bloquea, el registro dice qué
  dispositivo y qué dirección, y el driver se cierra: es un fallo suyo, como usar memoria que no tiene.
- Los dispositivos sin driver no ven nada. Hay dos excepciones: la memoria que el firmware [declara][rmrr] que un dispositivo necesita
  siempre, y la gráfica, que se queda sin traducir hasta que tenga driver, para no perder la pantalla.

**Sin IOMMU activa**, hay que elegir:

| Opción | A favor | En contra |
|---|---|---|
| No arrancar ningún driver con acceso a la RAM | Seguro | Sin USB, disco ni red: el equipo no sirve para nada |
| **Arrancarlos y decirlo** | Funciona igual que casi cualquier sistema sin IOMMU | Un driver con un fallo puede estropear la memoria de otros |

El aviso sale en el registro y en la consola en cada arranque. No sabemos si el Lenovo la tiene activa: lo dirá la prueba 2, y activarla en
el firmware, si hiciera falta, lo decide el usuario.

## Interrupciones

- Solo las que cada dispositivo envía como mensaje (MSI y MSI-X). En las líneas antiguas, que se comparten, un driver que no atiende la suya
  bloquea la de otro. Se añadirán en la fase 4 si algún dispositivo de los portátiles las necesita. El teclado PS/2 tiene la suya, que no
  comparte.
- El kernel solo despierta al driver. Si llegan más y no ha atendido la anterior, la silencia hasta que vuelva a esperar: un dispositivo
  estropeado no puede dejar sin CPU al resto.
- Según Intel, con x2APIC las interrupciones de los dispositivos tienen que pasar por la IOMMU. El Lenovo usa hoy ese modo. Si la IOMMU no
  puede hacerlo, el kernel arrancará en el modo anterior, que admite de sobra las 16 CPU.

## Si un driver falla

El orden importa: hasta que el dispositivo no para, puede seguir escribiendo en la memoria que le prestaron.

1. El kernel le quita el permiso para usar la RAM y enviar interrupciones, que es un bit de su configuración. Si hay IOMMU, también le quita
   toda la memoria.
2. Espera a que termine lo que tuviera a medias, y lo reinicia si el dispositivo lo admite.
3. **Solo entonces cierra las conexiones del driver** y suelta la memoria prestada. Así, cuando el servicio de archivos recibe el error,
   sabe que el disco ya no va a escribir en la memoria que le dio.
4. `init` arranca otro driver con el mismo `Device`, que empieza como si se acabara de encender el equipo, si admite el reinicio. Si no, ver
   [Límites conocidos](#límites-conocidos).

Si el dispositivo no para y no hay IOMMU que lo bloquee, el sistema se detiene con su pantalla de fallo: seguir sería arriesgar los datos.

Ocurre igual si el driver termina bien, si lo cierran o si se cierra su grupo. Lo hace el kernel, así que no depende de que el driver
colabore.

## Dispositivos detrás de otros

Los dispositivos USB no los ve el kernel, sino el driver del controlador. Hace lo mismo que el kernel: por cada uno que se conecta, avisa a
`init` y le da una puerta que solo sirve para ese. `init` busca en la misma tabla y arranca su driver, en su propio proceso: el teclado, el
almacenamiento.

Con los discos se repite: su driver lee la tabla de particiones y avisa de cada una, e `init` arranca su sistema de archivos. Una tabla
estropeada solo hace fallar al driver de ese disco.

Se descarta meterlo todo en el driver del controlador: un USB estropeado o malintencionado dejaría sin teclado. A cambio, cada operación da
un salto más.

## Discos: quién puede escribir

Cada regla la aplica quien está más cerca del disco, y no depende de que los de arriba hagan bien su trabajo:

- **Discos internos:** el driver NVMe que se publica no contiene ninguna orden de escritura, ni sabe construirla. `xtask` lo comprueba en
  cada imagen, como ya hace con el código de pruebas. La que sí escribe necesita, además de otra compilación, que el controlador sea el de
  QEMU ([0004](0004-arranque-y-diagnostico.md)).
- **USB:** el cargador dice de qué partición arrancó, y el driver de cada USB solo permite escribir si es la suya. No basta: hoy todas
  nuestras imágenes llevan el mismo identificador, así que dos USB de Alisio son iguales. `init`, que recibe el aviso de todos, espera a
  conocer los que ya estaban conectados. **Si coinciden dos, no se escribe en ninguno**, y lo dice. La [0019](0019-almacenamiento.md)
  concreta cómo.
- **Particiones:** la puerta que recibe cada sistema de archivos solo llega a su partición. Lo comprueba el driver en cada petición.
- El registro no guarda números de serie de ningún dispositivo.

## Cuánto cuesta

Cada proceso que hay en medio añade dos cambios de hilo a una operación suelta. En el Lenovo, cada uno tarda 1,8 µs con las demás CPU
libres, así que serían unos 4 µs por proceso. Es un cálculo, no una medida. Con muchas operaciones a la vez debería ser mucho menos, porque
un aviso sirve para varias. Lo dirá la tarea 22.

## Qué está hecho

En la tarea 6: el recorrido del bus, los objetos `Device`, `Interrupt` y el préstamo de memoria, la parada del dispositivo cuando su driver
termina, y el reparto de `init`. Probado en QEMU con dos dispositivos muy distintos: `edu`, hecho para aprender a escribir drivers, y una
tarjeta de red de Intel, detrás de un puente y con diez interrupciones. Los drivers de las pruebas fallan a mitad de una copia, terminan sin
avisar, se cierran a la fuerza, piden lo que no deben y usan su dispositivo desde seis hilos a la vez, sin orden.

En la tarea 7: la IOMMU de Intel (VT-d) y el modo de las interrupciones. Probado en QEMU con drivers que dan a su dispositivo direcciones de
otros, de préstamos que ya han terminado, de solo lectura o fuera de su sitio, y que envían interrupciones que no son suyas. En todos los
casos se bloquea, el registro lo dice y el driver se cierra. La lógica se prueba además con una IOMMU simulada que recuerda todo lo que el
manual le permite recordar.

En la tarea 8: la pantalla y el teclado PS/2, con sus puertos y con su interrupción, que también pasa por la IOMMU. Lo explica la
[0016](0016-consola-y-teclado.md). Son los primeros drivers de la imagen publicada.

En la tarea 10: el controlador USB, y los dispositivos que van y vienen detrás de él. Lo explica la [0018](0018-usb.md).

En la tarea 11: los discos USB y sus particiones, y quién puede escribir en ellas. Lo explica la [0019](0019-almacenamiento.md).

**Nada de esto se ha probado en hardware real.**

| Qué falta | Cuándo |
|---|---|
| Que un cliente use el segundo dispositivo de un mismo tipo | Tarea 12 |

Se ha concretado así:

- En la tabla de `init`, un servicio dice qué dispositivo maneja, por modelo o por tipo. Cada dispositivo tiene su propio programa: el
  primero se llama como dice la tabla, y los siguientes, `nombre-2`, `nombre-3`… Si dos entradas valen para el mismo, lo lleva la primera.
  Un driver sin dispositivo no arranca, y sus clientes lo saben.
- `init` solo busca dispositivos si alguien de su tabla los maneja.
- **La IOMMU se usa entera o no se usa.** Si alguna de sus unidades no puede hacer lo necesario, el arranque sigue sin ella y el registro
  dice por qué. Lo mismo con `iommu=off` en `CMDLINE.TXT`, por si en algún portátil da problemas.
- El registro dice en cada arranque si la IOMMU funciona, haya drivers o no.
- Cada préstamo tiene su propia dirección para el dispositivo, aunque la memoria sea la misma. Un préstamo que se cierra deja de servir antes
  de que esa memoria pueda ser de otro.
- El kernel no se fía de lo que el firmware declara: si una zona que un dispositivo «necesita siempre» está en la RAM que usa Alisio, no se la
  da, y lo dice.
- **Modo de las interrupciones:** x2APIC si la IOMMU comprueba las interrupciones y admite sus números de CPU, o si el firmware ya lo dejó
  activado; en los demás casos, el anterior. Si se queda en x2APIC sin que nadie las compruebe, el registro lo dice.
- Un dispositivo que no para, pero que la IOMMU tiene bloqueado, se da por perdido hasta el siguiente arranque. El sistema sigue.

## Límites conocidos

- **Un dispositivo que no se puede reiniciar guarda lo que su driver dejó a medias.** Mientras nadie lo use, no puede tocar la RAM. Pero si
  el siguiente driver le devuelve el permiso sin esperar a que acabe, termina de escribir donde le dijo el anterior, que ya es memoria de
  otro. Lo vimos en una prueba mal escrita: escribió en las tablas de páginas de un programa, y el equipo se reinició sin informe. Sin IOMMU
  solo lo evita el orden que explica `user/src/devices.rs`. Con ella, la escritura se bloquea, pero cuenta como un fallo del driver nuevo, que
  se cierra. Y si ya ha prestado memoria, esa dirección puede ser ahora de uno de sus préstamos. El orden sigue haciendo falta.
- Sin IOMMU, un driver que cierra un préstamo mientras su dispositivo aún lo usa causa el mismo daño.
- La IOMMU separa funciones PCIe. Dos del mismo chip podrían hablarse entre sí sin pasar por ella.
- **Detrás de un puente antiguo (de PCI Express a PCI), la IOMMU no distingue un dispositivo de otro.** Con ella activa, esos no pueden tener
  driver, y el registro lo dice. No hay ninguno en los inventarios del HP y el Lenovo.
- Un dispositivo que el firmware deja fuera de la IOMMU funciona como si no la hubiera, y el registro lo dice.
- La gráfica ve toda la memoria hasta que tenga driver.
- Una página con la tabla de interrupciones y otros registros se da entera al driver, si la IOMMU las comprueba. Con ella podría volver a
  activar un aviso que el kernel ha silenciado. Solo le llegaría a él, pero gastaría CPU.
- **QEMU no comprueba todo lo que hace una IOMMU de verdad:** deja pasar las interrupciones con el formato antiguo, también la del teclado,
  y no dice de qué dispositivo viene una que `edu` escribe como si fuera memoria. Lo primero está programado como dice el manual, pero no se
  ha visto funcionar.
- **Cuánto cuesta la IOMMU está sin medir.** En QEMU, con el equipo de pruebas saturado, los hilos tardan algo más en despertar con ella.
  Con el equipo libre no hay diferencia, así que parece cosa del emulador. Lo dirá la prueba 2.
- Lo que un dispositivo puede hacerse a sí mismo depende de su driver: la IOMMU no impide escribir en un disco. Por eso las reglas de los
  discos van aparte.
- El intérprete de ACPI (tarea 20) necesita la memoria y los puertos que pida el firmware, y con ellos se podrían tocar hasta los
  ventiladores, que es algo prohibido. Tendrá su propia lista cerrada, y su decisión.
- Conectar y desconectar dispositivos PCIe en marcha (Thunderbolt) queda fuera de esta fase.

## Qué nos haría cambiar de idea

- Que un driver cueste más de un 10 % de CPU adicional en una carga real, como dice la 0001.
- Que un dispositivo de los portátiles necesite tantos cambios en su configuración que la lista cerrada deje de ser corta.

[msix]: https://patchew.org/Xen/20230314101331.4194-1-roger.pau@citrix.com/
[rmrr]: https://docs.kernel.org/arch/x86/iommu.html
