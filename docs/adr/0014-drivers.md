# 0014. Drivers: qué recibe cada uno y cómo se le frena

**Propuesta el 2026-12-30. Espera la aprobación del usuario.** Es un diseño: no hay nada programado ni medido, salvo donde se dice.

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
4. `init` arranca otro driver con el mismo `Device`, que empieza como si se acabara de encender el equipo.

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
  conocer los que ya estaban conectados. **Si coinciden dos, no se escribe en ninguno**, y lo dice.
- **Particiones:** la puerta que recibe cada sistema de archivos solo llega a su partición. Lo comprueba el driver en cada petición.
- El registro no guarda números de serie de ningún dispositivo.

## Cuánto cuesta

Cada proceso que hay en medio añade dos cambios de hilo a una operación suelta. En el Lenovo, cada uno tarda 1,8 µs con las demás CPU
libres, así que serían unos 4 µs por proceso. Es un cálculo, no una medida. Con muchas operaciones a la vez debería ser mucho menos, porque
un aviso sirve para varias. Lo dirá la tarea 22.

## Límites conocidos

- La IOMMU separa funciones PCIe. Dos del mismo chip podrían hablarse entre sí sin pasar por ella.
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
