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

# Estado del proyecto

Las fases 0 y **1, kernel**, están cerradas. La **2, sistema base**, va por la tarea 11 de [23](fase-2-tareas.md). Las de la fase 1:

| Tarea | Estado |
|---|---|
| 1. Excepciones de CPU | Hecha |
| 2. Texto en pantalla | Hecha |
| 3. Registro de fallos en el USB | Hecha |
| 4. Asignador de páginas físicas | Hecha |
| 5. Memoria virtual del kernel | Hecha |
| 6. Montón del kernel | Hecha |
| 7. Detección de CPU y mitigaciones | Hecha |
| 8. Tablas ACPI, APIC y temporizador | Hecha |
| 9. Varios núcleos | Hecha |
| 10. Hilos y planificador | Hecha |
| 11. Interfaz nativa, solo diseño | Hecha: [decisión 0007](adr/0007-interfaz-nativa.md) |
| 12. Entrada al sistema y espacios de memoria separados | Hecha |
| 13. Objetos con permisos | Hecha |
| 14. Canales, esperas y futex | Hecha |
| 15. Dos procesos que se comunican | Hecha |
| 16. Pruebas de rendimiento | Hecha |
| 17. Primera prueba en el Lenovo | Hecha: [resultado](pruebas/01-lenovo-resultado.md) |

## Funciona

**Probado en el Lenovo** el 2026-12-30: el arranque desde USB, la pantalla, la memoria, el modo x2APIC, el reloj y el temporizador, los 16
hilos de CPU con los P y los E distinguidos, las protecciones de esa CPU, los programas que se comunican, el que falla sin afectar a los
demás, el modo restringido y la copia de espacios en las medidas, y el reinicio.

Solo en QEMU, y **sin probar en hardware real**: el panel rojo de fallo, los códigos QR, escribir en el USB, los errores de hardware, los
servicios, los dispositivos PCIe con sus drivers, la IOMMU, la consola, los teclados PS/2 y USB, los discos USB, el registro guardado en
ellos, el intérprete de órdenes y las pruebas de carga. En el HP y el MSI no se ha probado nada.

- `cargo xtask test` compila, crea la imagen y la arranca desde un USB emulado. Sale con error si algo falla.
- **Cargador UEFI:** lee el kernel, comprueba que es válido, lo mapea con los permisos de cada sección, mapea la RAM y
  cede el control. Explica en pantalla por qué no puede arrancar.
- **Kernel:** valida lo que recibe, informa por el puerto serie y en pantalla, y termina con código de éxito. Un `panic`
  termina con código de error.
- **Pantalla:** texto con fuente propia, con `ñ`, tildes y las letras de Europa occidental, en la resolución que deja el firmware, sin
  cambiar de modo. Hasta que arranca la consola, la dibuja el kernel. Los fallos salen en un panel rojo. Las pruebas leen el texto de una
  captura de QEMU, a 1280x800 y a 1920x1080, sin puerto serie.
- **Informe de fallos:** cualquier excepción de CPU termina con la causa, la dirección y los registros, en vez de reiniciar.
  Funciona también con la pila agotada o inservible, porque los fallos más graves usan pilas de emergencia propias.
- **El registro entero en la pantalla:** tras un fallo, y al terminar un arranque con `report=always`, salen códigos QR con todo el
  registro como texto ([decisión 0011](adr/0011-registro-en-pantalla.md)). El de un arranque en QEMU, unos 3 KB, cabe en tres. Las
  pruebas los recuperan de una captura y comprueban que son idénticos al puerto serie. Tres lectores ajenos los leen en la captura, y uno
  de ellos, también en todas las fotos simuladas. Falta un móvil de verdad.
- **El registro se guarda en el USB mientras el sistema funciona** ([decisión 0019](adr/0019-almacenamiento.md)), sin reiniciar y sin depender
  de la RAM. Cada arranque deja su archivo, `\ALISIO\LOGS\LOG001.TXT`, `LOG002.TXT`…, al día hasta el último segundo. Los archivos que hacen
  falta para arrancar no se tocan. Probado parando la máquina sin avisar, y con más de 2600 cortes de luz simulados en momentos al azar: lo que ya
  estaba guardado sigue ahí, y los demás archivos, intactos.
- **Informe guardado en el USB:** tras un fallo, el kernel espera 3 minutos y reinicia en caliente. El cargador guarda el
  registro en `\ALISIO\CRASH01.TXT` (hasta 99, sin sobrescribir) y espera una tecla antes de volver a arrancar.
  `crash-delay=` en `CMDLINE.TXT` cambia la espera. El kernel deja cinco copias en la RAM, basta con que una llegue intacta, y el
  cargador dice cómo ha encontrado cada una.
- **Registro de un arranque correcto:** con `report=always` en `CMDLINE.TXT`, como lleva la imagen publicada, al teclear `reiniciar` salen
  los códigos QR, el equipo se reinicia y el cargador guarda el registro en `\ALISIO\LOG01.TXT`, por el mismo camino que un fallo. Así
  vuelve el resultado de cada prueba en un portátil. Probado con un USB cuatro veces mayor que la imagen. **En el Lenovo no se guarda:** ver
  más abajo.
- **Solo se escribe en el USB del que arrancó.** Con el sistema en marcha, un programa solo puede escribir en una partición si `init` le da la
  puerta para eso, y solo hay una: la del arranque. Con otro USB de Alisio conectado, no se toca. **Si hay dos iguales, no se escribe en
  ninguno**, y tampoco si el sistema arrancó de un disco interno. Un USB que se conecta más tarde no recibe permiso nunca.
- **El cargador** no puede escribir si el firmware no indica que arrancó desde un USB. En cada
  arranque de prueba se comprueba que el disco queda idéntico byte a byte, salvo por los informes esperados.
- **Memoria física:** el kernel reparte bloques de 4 KiB a 2 MiB, los vuelve a unir al liberarlos y rechaza liberar algo que
  no esté repartido. Probado con mapas reales y aleatorios, y usando todas las páginas libres en QEMU. El primer MiB no se
  reparte nunca, porque hay firmware que escribe en él.
- **Memoria virtual:** el kernel arranca con las tablas del cargador, construye las suyas, cambia a ellas y libera las
  anteriores. La mitad baja de las direcciones queda vacía, reservada para los programas. Usa páginas de 1 GiB si la CPU las
  tiene.
- **Montón:** el kernel ya puede usar `Box`, `Vec` y el resto de `alloc`. Quedarse sin memoria devuelve un error y no espera;
  al liberar, todo vuelve a funcionar. Detecta que algo se libere dos veces.
- **Detección de CPU:** al arrancar, el kernel muestra el modelo, la versión del microcódigo, las funciones que usarán las
  próximas tareas, si el núcleo es P o E, si la virtualización está activada en el firmware y qué vulnerabilidades da por
  presentes. Solo descarta las que la CPU declara corregidas: con un microcódigo antiguo, las supone todas.
- **Errores de hardware:** el kernel activa el aviso (*machine check*) sin depender del firmware. Un error grave termina en
  un informe con el componente, el código y la dirección. Los errores que el hardware ha corregido por su cuenta salen al
  arrancar o en el siguiente informe de fallo. Probado con errores inyectados desde QEMU.
- **Interrupciones:** el kernel silencia lo que el firmware deje en marcha y después las activa. Una interrupción que nadie
  ha pedido se apunta en el registro y no detiene nada. Los problemas graves que avisa el chipset (NMI) terminan en un
  informe. Usa el modo moderno del controlador (x2APIC) si la IOMMU comprueba las interrupciones o si el firmware ya lo había activado.
- **Reloj y temporizador:** el reloj es el contador de la CPU, con la frecuencia que ella declara o, si no la declara,
  medida con el reloj ACPI. El temporizador usa TSC-deadline si existe y, si no, la cuenta atrás del APIC. En cada arranque se
  comprueba que funciona, sin confundir uno que llega tarde con uno parado. Un temporizador de 1 ms cuenta bien durante medio
  segundo con los dos métodos y en los dos modos.
- **Varios núcleos:** el kernel arranca todos los que el firmware da por activos, cada uno con sus pilas, sus datos y su
  temporizador. Probado con 1, 4 y 8, con 16 y 24 GB, como el Lenovo, y con números salteados. En las pruebas se reparten trabajo
  y usan a la vez el montón, la memoria y el registro. Si uno no responde, el arranque sigue sin él y lo dice.
- **Mismo reloj en todos los núcleos:** al arrancar se compara el de cada uno con el del primero. Si difiere y la CPU lo
  permite, se corrige; si no, ese núcleo no se usa, porque el tiempo daría saltos al cambiar de núcleo.
- **Fallos con varios núcleos:** el primero que falla detiene a los demás y hace el único informe, que dice en qué núcleo
  fue. Si el hardware ha fallado, incluye lo que haya visto cada uno.
- **Hilos:** el kernel puede lanzar hilos, esperarlos, dormirlos y despertarlos, y cambian de CPU cuando conviene. Cada uno
  tiene su pila, con un hueco de guarda. Sin memoria para otro hilo, devuelve un error y todo sigue. Las CPU sin trabajo
  duermen sin interrupciones.
- **Planificador:** reparte las CPU según lo que cada hilo ha usado ([decisión 0006](adr/0006-planificador.md)), con una cola en
  cada CPU ([decisión 0010](adr/0010-cola-por-cpu.md)): las que ejecutan hilos distintos no se frenan entre sí. Probado durante
  un minuto en QEMU, con más hilos que CPU, y con simulaciones de los tres portátiles. Los hilos normales prefieren los núcleos P;
  los de segundo plano, los E.
- **Programas:** el kernel ejecuta el primero, `\ALISIO\INIT.ELF`. Los demás los arranca un programa con llamadas, desde
  `\ALISIO\PROGRAMS.BIN`, que trae el cargador. Cada uno tiene su memoria y uno o varios hilos, que pueden cambiar de CPU. Sus registros,
  también los SSE y AVX, se conservan. Probado con 12 programas a la vez en 4 CPU, y sin memoria suficiente para otro.
- **Grupos:** cada programa que arranca `init` está en un grupo, con un límite de memoria y de hilos, y todo lo del grupo se cierra junto
  ([decisión 0012](adr/0012-grupos.md)). Se cuenta también lo que el kernel usa por cada programa. Probado con programas que piden
  sin parar memoria, objetos, hilos, procesos y mensajes: los demás siguen, y al cerrar el grupo vuelve todo.
- **Reparto de CPU por grupo:** tener más hilos no da más CPU cuando otros la quieren. Con 2000 hilos en un grupo, un hilo de otro recibe lo
  que le toca.
- **Un programa falla y los demás siguen:** quien le preguntaba recibe un error en vez de esperar para siempre, y quien lo arrancó sabe por
  qué terminó. Probado con cientos de programas que fallan de 13 formas mientras cuatro hilos les preguntan: cada pregunta acaba con su
  respuesta o con un error, y toda la memoria vuelve.
- **Servicios:** `init` arranca los de su tabla, da a cada programa solo lo que puede usar, los vigila y pone otro en el lugar del que falle
  ([decisión 0013](adr/0013-servicios.md)). Los clientes vuelven a llamar a la misma puerta. El que falla cinco veces en un minuto se da por
  perdido, y el resto sigue. Al final se cierran en orden: ninguno termina mientras alguien lo necesite. Probado con servicios que fallan
  por error o terminan sin avisar, que nunca arrancan, que no terminan cuando se les pide o que no miran sus puertas, y con un cliente que
  envía basura sin parar: los demás reciben sus respuestas y no queda nada sin devolver.
- **Intérprete de órdenes** ([decisión 0017](adr/0017-interprete-de-ordenes.md)): el sistema sigue en marcha hasta que alguien pida
  reiniciar. Se teclea `ayuda`, `programas`, `terminar NOMBRE`, `memoria`, `dispositivos`, `medir` o `reiniciar`. Los errores se explican.
  Si falla el intérprete, arranca otro.
- **Terminar un programa a mano** no estropea a los demás: si alguien lo necesita, vuelve en el acto. Probado con todos los servicios,
  también con la consola, el teclado y el propio intérprete, tecleando después de cada uno.
- **Un programa puede arrancar otros** con parte de lo que él puede usar. Los servicios saben quién es cada uno y quién lo ha traído
  (`shell/measure`), así que nadie puede hacerse pasar por otro. Si el servicio falla, el siguiente los vuelve a conocer. Todos terminan con
  quien los arrancó.
- **Registro:** los programas escriben en él a través del servicio `log`, que pone el nombre de cada uno. En la imagen publicada, solo
  `init` y `log` tienen permiso para usar el del kernel. Si `log` falla, el siguiente recibe la línea que estaba a medias.
- **Consola** ([decisión 0016](adr/0016-consola-y-teclado.md)): un servicio dibuja en la pantalla lo que dicen los programas y, en directo y
  más apagado, el registro. Un programa puede pedir una línea, que se puede corregir mientras se escribe. Si la quieren varios, van por
  turnos.
- **Teclado PS/2 con distribución española:** tildes, `ñ`, AltGr, Bloq Mayús y bloque numérico. Lo maneja su propio programa, que solo puede
  dar al controlador seis órdenes: ninguna de las que reinician el equipo. Probado en QEMU tecleando frases enteras, con un programa que
  intenta molestar mientras tanto.
- **USB** ([decisión 0018](adr/0018-usb.md)): un programa maneja el controlador (xHCI) y los concentradores, y cada dispositivo tiene además
  el suyo, que solo puede usar lo que es de su interfaz. **Se puede conectar y desconectar en marcha**, también a través de concentradores: al
  conectar algo arranca su driver, y al quitarlo, termina. `dispositivos` enseña todo lo conectado, tenga driver o no. Hay drivers para
  teclados, que se pueden usar varios a la vez y junto al PS/2, y para discos y memorias, con sus particiones.
- **Un USB que falla o que miente no afecta a los demás.** Probado con un controlador simulado que exige lo que dice la norma y con
  dispositivos simulados que dan datos falsos, no responden o se desconectan en cualquier paso. En QEMU, quitando y poniendo teclados deprisa,
  cerrando `usb` mientras alguien escribe y con un driver que pide lo que no debe.
- **Si la consola o el teclado fallan, vuelven solos** y nadie tiene que hacer nada: se sigue escribiendo, y Bloq Mayús sigue como estaba. **Si
  falla el kernel, recupera la pantalla** aunque un programa esté dibujando sin parar.
- **Dispositivos:** el kernel recorre PCIe al arrancar y pone en el registro qué hay, sin números de serie y sin cambiar nada. En QEMU
  encuentra también lo que está detrás de un puente.
- **Drivers en su propio proceso** ([decisión 0014](adr/0014-drivers.md)): `init` da cada dispositivo al programa que su tabla dice, uno por
  dispositivo. El driver usa sus registros, espera sus interrupciones (MSI y MSI-X) y le presta memoria. No puede ver ni pedir otro
  dispositivo, cambiar su configuración, ver la tabla de interrupciones ni pasar lo suyo a otro programa.
- **Si un driver falla, el dispositivo se para antes de soltar nada**, y después `init` arranca otro con el mismo. Probado con drivers que
  fallan de cuatro formas mientras su dispositivo escribe en la memoria: nada se escribe después. Mientras, otro servicio sigue
  respondiendo.
- **Cada dispositivo solo ve la memoria que le prestan** (IOMMU de Intel, VT-d). Si intenta usar otra, o enviar una interrupción que no es
  suya, no puede: el registro dice qué dispositivo y qué dirección, y su driver se cierra e `init` arranca otro. Los que no tienen driver no
  ven nada, salvo la gráfica y la memoria que el firmware dice que necesitan. Probado con nueve errores distintos, con una y varias CPU, y con
  servicios que se equivocan mientras otros trabajan.
- **Sin IOMMU, los drivers funcionan igual** y el registro lo dice en cada arranque, con el motivo. Un dispositivo que no para detiene entonces
  el sistema con su informe; con ella, solo se queda sin usar. `iommu=off` en `CMDLINE.TXT` la desactiva.
- **Un dispositivo que interrumpe sin parar** no quita CPU a nadie: de 80 000 avisos, el kernel atiende menos de 1000. También probado con
  seis hilos que usan un dispositivo a la vez, sin orden, mientras interrumpe.
- **Si `init` falla**, el sistema se detiene como con un fallo del kernel: pantalla, códigos QR, registro guardado y reinicio.
- **Llamadas al sistema:** con `SYSCALL`, como dice la decisión 0007. Hay 41. Un número desconocido, una dirección que no es del programa o
  un argumento erróneo devuelven un error.
- **Objetos con permisos:** proceso, hilo, memoria, espacio de memoria, evento, canal, respuesta, grupo, dispositivo, interrupción y
  préstamo. Un programa solo puede usar los que le han dado, y cada identificador dice para qué. Los permisos se quitan, nunca se añaden.
  Usar uno ajeno, cerrado, sin permiso o de otro tipo da el error que toca, también con decenas de miles de llamadas al azar que la prueba
  compara con lo que debería pasar.
- **Memoria compartida:** varios programas pueden ver la misma, cada uno con sus permisos. Nunca hay memoria en la que se pueda
  escribir y ejecutar a la vez desde el mismo sitio.
- **Quitar memoria a un programa:** cuando la llamada termina, ningún hilo puede usarla ya, en ninguna CPU. Probado con un hilo
  que la usa sin parar mientras otro la quita, y con seis hilos que cambian el mismo espacio a la vez.
- **Esperar:** una sola llamada espera a uno o a todos los de una lista de hasta 128, con un límite de tiempo: que un evento
  esté activo, que un programa o un hilo termine, que un canal tenga mensajes o sitio o se cierre, o que cambie una palabra de la
  memoria (futex), también entre programas. Otro hilo puede interrumpir la espera. Probado con decenas de miles de esperas en cada
  programa, varios a la vez y más hilos que CPU: turnos, un mutex con sus avisos, cinco filósofos que cogen dos cosas a la vez,
  y preguntas que se interrumpen o caducan. Si un aviso se perdiera, la prueba falla.
- **Mensajes:** los canales llevan hasta 4 KiB y 16 objetos por mensaje, y hasta 64 mensajes por leer. Un programa puede preguntar y
  esperar la respuesta en una sola llamada. Si quien tenía que responder termina o se olvida, quien preguntó recibe un error.
- **Quien espera presta su importancia:** un trabajo de segundo plano pasa por delante mientras alguien importante lo espera, por un
  mensaje o por un mutex, aunque haya otros en medio. Medido en QEMU con las CPU llenas: avanza al menos 4 veces más que otro igual
  al que nadie espera, y vuelve a lo normal al responder.
- **Medidas de rendimiento:** en cada arranque se mide cuánto tarda y cuánto esperan las CPU por los candados del kernel, y con la orden
  `medir`, cuánto tardan una llamada, un cambio de hilo y un mensaje. `cargo xtask measure` las guarda en
  [`rendimiento/`](rendimiento/README.md), un archivo por equipo, y las compara con las anteriores.
- **Programas de otros sistemas (prototipo del modo restringido):** un programa nuestro, el traductor, puede ejecutar otro en su
  mismo hilo. El otro no ve la memoria del traductor ni puede llamar al kernel: cada llamada, fallo o interrupción vuelve al
  traductor, que puede leer y cambiar su memoria y sus registros. Aún no hay ningún traductor de verdad: los programas de las
  pruebas son unas pocas instrucciones ([decisión 0008](adr/0008-modo-restringido-y-copia.md)).
- **Copiar un espacio de memoria (prototipo):** es lo que `fork` de Linux necesita. La copia comparte las páginas con el original hasta
  que alguno escribe en ellas, y entonces se copia solo esa. Cada zona dice si se copia, se comparte, se omite o empieza a cero. Probado
  con copias de copias, sin memoria, y mientras cuatro hilos escriben sin parar: no se pierde nada de lo escrito.
- **Terminar un programa:** se puede en cualquier momento, aunque tenga varios hilos en medio de llamadas o esperando. Devuelve
  toda su memoria, y quien tenga su proceso puede saber cómo acabó.
- **Memoria reservada para el kernel:** los programas no pueden quedarse con los últimos 4 MiB. Probado con cinco que piden a la
  vez toda la que pueden: reciben un error y el kernel sigue.
- **Lo que un programa hace mal solo termina ese programa:** probado con 40 instrucciones prohibidas o erróneas y con
  accesos a memoria del kernel, a su propio código y a direcciones imposibles. El registro dice la causa y los registros.
- **El kernel fuera del alcance de los programas:** en CPU con Meltdown, sus tablas solo tienen el código de entrada, la tabla
  de interrupciones y una página por CPU: 7 páginas con 4 CPU. Una prueba recorre las tablas y lo comprueba. En las demás CPU
  está, pero sin permiso. El kernel tampoco puede leer ni ejecutar por error la memoria de un programa (SMAP y SMEP).
- **Protecciones contra los fallos de diseño de la CPU:** cada CPU activa las que necesita contra Meltdown, Spectre v2, MDS,
  TAA, MMIO, RFDS y BHI, y dice en el registro cuáles usa y cuáles le faltan. Probado con los datos de los tres portátiles.
- **Sensores térmicos:** si el firmware atiende el del primer núcleo, el kernel se lo deja igual en los demás, que lo pierden
  al arrancar.
- **Protección de memoria comprobada**, con las tablas del kernel: no se puede escribir en código ni en constantes, tampoco
  por el mapa directo de la RAM, ni ejecutar datos, ni usar la dirección cero. Cada pila tiene su página de guarda.
- **Imagen:** GPT y FAT32 generados por `xtask`, aceptados por `sgdisk`, `fsck.fat` y `mtools`.
- **Script de inventario:** 41 pruebas con datos simulados, y una ejecución real en Windows (máquina virtual, PowerShell 5.1) en cada
  cambio. Batería, panel táctil y NVIDIA, solo con datos simulados.

## Límites conocidos

- Toda excepción del kernel detiene el sistema, y también una NMI o un error de hardware mientras corre un programa.
- **Drivers:**
  - No sabemos si el Lenovo tiene la IOMMU activa. Sin ella, un driver con un fallo puede hacer que su dispositivo estropee cualquier
    memoria. Lo dirá la prueba 2.
  - La IOMMU está escrita según el manual de Intel y probada con la que imita QEMU, que perdona cosas que una de verdad no. La
    [0014](adr/0014-drivers.md) dice cuáles, y qué dispositivos no pueden tener driver con ella. **Sin probar en hardware real.**
  - Un dispositivo que no se puede reiniciar guarda lo que su driver dejó a medias. El siguiente driver debe esperar a que acabe antes de
    dejarle usar la memoria; si no, y sin IOMMU, escribe donde ya hay otra cosa.
  - La imagen publicada solo lleva los de la pantalla, el teclado PS/2, el controlador USB, los teclados USB y los discos USB.
  - De las líneas de interrupción antiguas solo se usa la del teclado. Lo que se conecta en marcha solo se detecta si es USB.
- **USB:**
  - Sin ratón, sonido, cámara ni Bluetooth.
  - **Discos:** solo con sectores de 512 bytes, tabla de particiones GPT y menos de 2 TiB. Los que el usuario compra suelen venir con otra
    tabla (MBR), así que hoy solo se entiende el de Alisio. No se rodea ningún defecto de un USB concreto: ninguno se ha probado.
  - Hasta 32 dispositivos por controlador, contando concentradores, y 31 interfaces a la vez.
  - Un teclado que no admita el modo de arranque no tiene driver. Las teclas multimedia no hacen nada.
  - **Los concentradores USB 2.0 y 3 solo se han probado con los simulados.** El de QEMU es de los más antiguos.
  - Los conectores no se duermen cuando no se usan: gasta algo más de batería.
- **Consola y teclado:**
  - **Sin un teclado PS/2 o USB que funcione no se puede pedir nada**, tampoco que se reinicie. El registro se guarda igual en el
    USB. Según el [inventario](HARDWARE.md), los teclados del HP y el Lenovo son PS/2.
  - `terminar` no pide confirmación. Hoy no se pierde nada, porque ningún programa tiene datos que guardar.
  - Al final de una prueba, los códigos QR no dejan sitio en la pantalla para todas las cifras: están en ellos y en `LOG01.TXT`.
  - Lo que el kernel escribe sin que hable ningún programa sale en la consola con la siguiente línea de alguno.
  - No se puede volver hacia arriba, ni hay historial. Solo hay distribución española.
  - Si el firmware dice que el teclado PS/2 avisa de otra forma que en los primeros PC, no se usa, y el registro lo dice.
  - Sin medir lo que tarda en dibujar en una pantalla de verdad.
- x2APIC y TSC-deadline solo se pueden probar en GitHub Actions, que tiene KVM. Los escenarios exigen allí que se usen.
- QEMU no imita la caché, así que no se nota si los registros de un dispositivo se mapean mal. Solo se comprueba que las
  tablas de páginas son correctas.
- La frecuencia medida del reloj puede desviarse unas pocas partes por cien mil, varios segundos al día. Se corregirá con la
  hora de la red.
- Sin tablas ACPI de interrupciones, o sin ningún reloj con el que medir, el kernel se detiene y lo explica.
- **Protecciones de la CPU:** QEMU no tiene estos fallos, así que las pruebas demuestran que se activan y que no rompen nada,
  no que protejan. Lo que queda sin cubrir:
  - En el HP, dos programas en las dos mitades de un mismo núcleo podrían espiarse (MDS). Solo se evita del todo sin
    Hyper-Threading, o si el planificador no junta programas que no se fían entre sí.
  - Spectre v4 (SSB): un programa solo ve datos suyos. Afecta a los que ejecutan código ajeno, como un navegador, que podrán
    pedir la protección cuando existan.
  - En CPU con Meltdown, durante unas pocas instrucciones un programa podría ver el registro RAX de otro que entra al kernel en
    otra CPU, y dónde estaba.
- **Coste de las protecciones, sin medir:** en el HP cada llamada cambia de tablas dos veces y vacía la caché de direcciones.
  Usar PCID lo evitaría en parte. `cargo xtask measure` ya lo mide: se decidirá cuando el HP esté disponible.
- Los programas se compilan sin SSE por ahora, aunque pueden usarlo. No se les ofrece AVX-512 ni otros registros más nuevos.
  Cada uno tiene siempre las mismas direcciones.
- **Servicios:**
  - Un servicio atascado, que no termina, no se detecta solo. Quien le pregunta puede poner un límite de tiempo.
  - Uno que falla varias veces seguidas tarda hasta 10 s en volver.
  - Los anillos y dar permisos distintos a cada cliente llegan con lo primero que los use: tareas 12 y 16.
  - Una línea se pierde si `log` tarda más de 1 s en volver.
  - Ninguna prueba nota que un programa gaste CPU sin hacer nada útil: nadie mide lo que gasta cada uno. Se podrá cuando `programas` lo
    enseñe.
- **Registro en el USB:** 1 MiB por arranque y 999 archivos. Con el USB lleno no se guarda, y el registro lo dice: hay que borrar los antiguos
  desde otro equipo. Un corte puede llevarse el último segundo, y si llega en los 2 o 3 primeros, ese arranque no deja archivo. Llevan la
  fecha 1-1-1980. Depende de que el USB no mienta cuando dice que ha guardado algo.
- Los archivos del USB no llevan suma de comprobación: uno cortado se detecta, pero un byte cambiado, no siempre.
- **Objetos:**
  - La memoria se reserva entera al crearla, no al usarla, y cada objeto tiene como mucho 1 GiB.
  - Un grupo que llega a su límite de memoria se entera al fallar una llamada, sin aviso previo. Un programa que escribe en una página
    copiada sin memoria para ella termina; un traductor recibe un aviso.
  - Un hilo que solo calcula tarda hasta 3 ms en enterarse de que su programa ha terminado, o de que alguien lo interrumpe.
  - Quitar solo una parte de una zona de memoria no libera sus páginas hasta que se quita el resto.
- **Prototipos de la tarea 16:** la [decisión 0008](adr/0008-modo-restringido-y-copia.md) dice qué les falta y cuándo se hará. Lo
  principal: un traductor no debe tener datos que su programa no pueda saber, porque la CPU podría filtrarlos (Spectre).
  - Las tablas de páginas de un espacio no se liberan hasta que se libera el espacio.
- **Esperas y mensajes:**
  - En el Lenovo, con las 16 CPU cambiando de hilo a la vez, cada cambio tardaba 22 veces más ([medidas](rendimiento/README.md)). Los
    candados de las esperas y de los hilos ya están repartidos ([0009](adr/0009-candados-de-las-esperas.md) y
    [0010](adr/0010-cola-por-cpu.md)), **sin probar en hardware real**: la cifra saldrá en la segunda prueba.
  - Despertar a miles de hilos a la vez se hace con las interrupciones cortadas.
  - Un mensaje con canales se rechaza si alguno quedaría dentro de sí mismo, o si habría que mirar más de 1024 mensajes y canales para saberlo.
  - Mientras nadie recibe un mensaje, no se sabe quién hará el trabajo, así que quien pregunta aún no presta su importancia.
  - Un programa sin sitio en su tabla para los objetos de una respuesta los pierde: su pregunta acaba con el error de falta de
    memoria.
  - Leer la hora es una llamada (`TIME`). Se leerá sin llamar cuando el kernel comparta el reloj con los programas.
- El kernel necesita `XSAVE` y `FSGSBASE` para ejecutar programas. Los tres portátiles los tienen; sin ellos, se detiene y lo
  explica.
- Los datos de CPU de las pruebas salen del inventario del HP, de las tablas de Intel y de registros públicos de equipos
  iguales o parecidos. Los inventarios del HP y el Lenovo confirman el modelo de CPU; falta el del MSI. En QEMU no hay núcleos
  P y E: distinguirlos solo está probado con datos simulados, y repartir hilos entre ellos, con CPU que fingen ser de cada tipo.
- **Planificador:** usa como mucho 64 CPU, y avisa si hay más. Todavía no usa Intel Thread Director, que QEMU no imita. Una CPU
  ocupada recibe una interrupción cada 3 ms aunque nadie más la quiera. La espera es con `hlt`; los estados que más batería
  ahorran llegarán con la gestión de energía.
- El kernel guarda hasta 48 pilas de hilos que han terminado, de 32 KiB, para los siguientes. Las demás vuelven a la memoria libre.
  Las guardadas pueden estar lejos unas de otras: tras tener 1000 hilos a la vez, unos 25 MiB libres quedan en trozos de menos de 1 MiB.
- Los hilos del kernel no pueden usar registros SSE ni AVX: son de los programas.
- Corregir el reloj de un núcleo solo se puede probar en GitHub Actions. Que a un núcleo le falte una función que otro tiene
  no se puede probar en QEMU, donde todos son iguales.
- El kernel confía en que el firmware configura igual en todos los núcleos qué memoria usa la caché (MTRR). No lo comprueba.
- Quien espera un candado demasiado tiempo, unos segundos, detiene el sistema y dice dónde. Es a propósito: sería un error
  del kernel, y sin el aviso el equipo se quedaría colgado sin explicación.
- Si las tablas nuevas del kernel fueran erróneas, el equipo se reiniciaría sin informe: durante el cambio no hay forma de
  avisar. En QEMU lo cubren los arranques de prueba.
- La fuente tiene ASCII, las letras de Europa occidental, `€` y `…`. El resto sale como un recuadro. Los mensajes del sistema están en
  inglés.
- Las pantallas con un formato de color poco habitual, o a las que el firmware no da acceso directo, no se usan. El cargador
  lo avisa.
- El modo de escritura rápida en pantalla (*write-combining*) no se nota en QEMU: su efecto solo se verá en los portátiles.
- Windows no da letra a la partición del USB, porque es de sistema EFI: las instrucciones de la prueba traen la orden que la muestra.
- **Informe en el USB:** en el Lenovo no llegó al arranque siguiente: [#38](https://github.com/V01D-RST/Alisio/issues/38). Las causas
  posibles son que el firmware reinicie cortando la corriente, que Windows le haya pedido borrar la RAM, que la borre siempre o que use esas
  zonas. Las dos primeras ya se tratan o se detectan, **sin probar en hardware real**; la prueba 2 dirá cuál es. Falta comprobarlo en el HP
  y el MSI.
- **Códigos QR:** a 1920x1080, los puntos son muy pequeños si el registro pasa de unos 8,5 KB, y falta lo más antiguo si pasa de unos
  14 KB. En pantallas menores, antes.
- Tras un fallo hay que volver a elegir el USB en el menú de arranque si el equipo no lo hace solo. No se puede fijar sin
  escribir variables UEFI, que está prohibido.
- El reinicio usa el registro que indican las tablas ACPI, solo si es un puerto de E/S. Si no, el informe queda en pantalla.
- Si el equipo se reinicia sin que el kernel detecte el fallo, no hay informe.
- No hay bloques contiguos de más de 2 MiB, así que una lista del kernel no puede pasar de ese tamaño.
- **Sustitutos temporales (`STUB`):** ninguno.

## Siguiente paso

La duodécima de las [tareas de la fase 2](fase-2-tareas.md), [#50](https://github.com/V01D-RST/Alisio/issues/50): discos NVMe, solo para leer.
Trae también los anillos de la [0013](adr/0013-servicios.md). Las once primeras están hechas, a falta de lo que diga el Lenovo en la prueba 2
(tarea 13) sobre los candados, el registro ([#38](https://github.com/V01D-RST/Alisio/issues/38)), la IOMMU, el teclado, el intérprete, el USB
y los discos USB.

Las siguientes versiones las publica el usuario con un [flujo de GitHub Actions](pruebas/README.md). Su último paso, crear la versión,
está sin probar hasta que lo lance por primera vez.

## Pendiente del usuario

- Probar en el HP cuando esté disponible. La fase 1 se cierra con el Lenovo ([`SPEC.md`](SPEC.md), sección 14). Hasta entonces
  quedan sin comprobar el aislamiento contra Meltdown en una CPU que lo necesita y el coste de las llamadas, y sin decidir si usar
  PCID.
- Ejecutar el [script de inventario](../tools/hwinfo/README.md) en el MSI, cuando pueda. Los del HP y el Lenovo están en
  [`HARDWARE.md`](HARDWARE.md).

## Datos del entorno en la nube

- Cada sesión empieza sin QEMU: ejecutar `tools/setup-dev.sh`.
- No hay KVM, así que QEMU emula: sin PCID, INVPCID, x2APIC, TSC-deadline, TSC_ADJUST ni núcleos P/E, e imita una CPU
  AMD. GitHub Actions sí tiene KVM.
- Las máquinas de GitHub Actions pueden ser AMD o Intel. En las AMD, IBRS y otras protecciones de Intel no se ejecutan de verdad,
  y QEMU declara que no hay Meltdown: para probarlo hay que quitar `arch-capabilities` a la CPU del escenario.
- **KVM falla en algunos equipos de GitHub Actions**, los que tienen un Xeon 6975P-C: `KVM: entry failed, hardware error 0x7`. La máquina se
  queda parada, y el kernel no puede ni contestar a una NMI. Ese número significa que la CPU no acepta los campos que escribe KVM; si fuera
  el estado del sistema, sería otro. Turnando dos versiones del sistema en esos equipos, la de antes de la tarea 11 falló 16 veces en 42
  vueltas, en cuatro escenarios, y la nueva, ninguna; en la CI también ha fallado la nueva. El volcado de KVM no enseña nada que dependa del
  sistema. No sabemos qué campo rechaza. `xtask` lo reconoce, repite ese escenario hasta dos veces y lo dice. Cualquier otro fallo cuenta a
  la primera.
- El QEMU 8.2.2 de la nube se cae de vez en cuando al emular (2 de unos 4500 arranques), en `address_space_translate_for_iotlb`. Con KVM
  no usa esa parte.
- Las cifras de tiempo de la nube y de CI no sirven como rendimiento.
- PowerShell se descarga de `packages.microsoft.com` (paquete `powershell`).
