# Estado del proyecto

Fase actual: **1, kernel**. La fase 0 está cerrada y fusionada.

| Tarea | Estado |
|---|---|
| 1. Excepciones de CPU | Hecha |
| 2. Texto en pantalla | Hecha |
| 3. Registro de fallos en el USB | Hecha |
| 4. Asignador de páginas físicas | Hecha |
| 5. Memoria virtual del kernel | Hecha |
| 6. Montón del kernel | Hecha |
| 7. Detección de CPU y mitigaciones | Hecha |
| 8. Tablas ACPI, APIC y temporizador | Hecha, a falta de fusionar |
| 9 a 17 | Sin empezar, ver [la lista](fase-1-tareas.md) |

## Funciona

Todo en QEMU y **sin probar en hardware real**.

- `cargo xtask test` compila, crea la imagen y la arranca desde un USB emulado. Sale con error si algo falla.
- **Cargador UEFI:** lee el kernel, comprueba que es válido, lo mapea con los permisos de cada sección, mapea la RAM y
  cede el control. Explica en pantalla por qué no puede arrancar.
- **Kernel:** valida lo que recibe, informa por el puerto serie y en pantalla, y termina con código de éxito. Un `panic`
  termina con código de error.
- **Pantalla:** texto con fuente propia, en la resolución que deja el firmware, sin cambiar de modo. Los fallos salen en un
  panel rojo. Las pruebas leen el texto de una captura de QEMU, a 1280x800 y a 1920x1080, sin puerto serie.
- **Informe de fallos:** cualquier excepción de CPU termina con la causa, la dirección y los registros, en vez de reiniciar.
  Funciona también con la pila agotada o inservible, porque los fallos más graves usan pilas de emergencia propias.
- **Informe guardado en el USB:** tras un fallo, el kernel espera 60 segundos y reinicia en caliente. El cargador guarda el
  registro en `\ALISIO\CRASH01.TXT` (hasta 99, sin sobrescribir) y espera una tecla antes de volver a arrancar.
  `crash-delay=` en `CMDLINE.TXT` cambia la espera.
- **Solo se escribe en el USB:** el cargador no puede escribir si el firmware no indica que arrancó desde un USB. En cada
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
  informe. Usa el modo moderno del controlador (x2APIC) si la CPU lo tiene.
- **Reloj y temporizador:** el reloj es el contador de la CPU, con la frecuencia que ella declara o, si no la declara,
  medida con el reloj ACPI. El temporizador usa TSC-deadline si existe y, si no, la cuenta atrás del APIC. En cada arranque se
  comprueba que funciona. Un temporizador de 1 ms cuenta bien durante medio segundo con los dos métodos y en los dos modos.
- **Protección de memoria comprobada**, con las tablas del kernel: no se puede escribir en código ni en constantes, tampoco
  por el mapa directo de la RAM, ni ejecutar datos, ni usar la dirección cero. Cada pila tiene su página de guarda.
- **Imagen:** GPT y FAT32 generados por `xtask`, aceptados por `sgdisk`, `fsck.fat` y `mtools`.
- **Script de inventario:** 41 pruebas con datos simulados, y una ejecución real en Windows (máquina virtual, PowerShell
  5.1) en cada cambio. Batería, panel táctil y NVIDIA, solo con datos simulados.

## Límites conocidos

- Toda excepción detiene el sistema, también una NMI. La única interrupción en uso es la del temporizador: las de los
  dispositivos están silenciadas hasta que tengan driver.
- x2APIC y TSC-deadline solo se pueden probar en GitHub Actions, que tiene KVM. Los escenarios exigen allí que se usen.
- Según Intel, para recibir interrupciones de dispositivos en modo x2APIC hay que activar antes su traducción en el IOMMU
  (VT-d). Hay que hacerlo antes del primer driver con interrupciones.
- QEMU no imita la caché, así que no se nota si los registros de un dispositivo se mapean mal. Solo se comprueba que las
  tablas de páginas son correctas.
- La frecuencia medida del reloj puede desviarse unas pocas partes por cien mil, varios segundos al día. Se corregirá con la
  hora de la red.
- Sin tablas ACPI de interrupciones, o sin ningún reloj con el que medir, el kernel se detiene y lo explica.
- Las vulnerabilidades solo se detectan. Las protecciones se activan en la tarea 12, cuando haya programas de los que
  protegerse.
- Los datos de CPU de las pruebas salen del inventario del HP, de las tablas de Intel y de registros públicos de equipos
  iguales o parecidos; los del Lenovo y el MSI están por confirmar. En QEMU no hay núcleos P y E: distinguirlos solo está
  probado con datos simulados.
- Muchas CPU Intel avisan de un error grave a todos los núcleos a la vez, y el kernel solo prepara el que usa. Hasta la
  tarea 9, un error así aún puede reiniciar el equipo sin informe.
- Si las tablas nuevas del kernel fueran erróneas, el equipo se reiniciaría sin informe: durante el cambio no hay forma de
  avisar. En QEMU lo cubren los arranques de prueba.
- La fuente solo tiene caracteres ASCII: el resto sale como un recuadro. Los mensajes del kernel están en inglés.
- Las pantallas con un formato de color poco habitual, o a las que el firmware no da acceso directo, no se usan. El cargador
  lo avisa.
- El modo de escritura rápida en pantalla (*write-combining*) no se nota en QEMU: su efecto solo se verá en los portátiles.
- La imagen de `cargo xtask image` ya muestra el registro en pantalla, pero la primera prueba en el HP es la tarea 17.
- **Informe en el USB:** hay que comprobar en cada portátil que el firmware conserva la RAM al reiniciar. En QEMU tampoco se
  puede comprobar que los datos salen de la caché de la CPU a la RAM antes de reiniciar.
- Tras un fallo hay que volver a elegir el USB en el menú de arranque si el equipo no lo hace solo. No se puede fijar sin
  escribir variables UEFI, que está prohibido.
- El reinicio usa el registro que indican las tablas ACPI, solo si es un puerto de E/S. Si no, el informe queda en pantalla.
- Si el equipo se reinicia sin que el kernel detecte el fallo, no hay informe.
- Solo se usa un núcleo. Los candados del kernel no esperan: si el montón está ocupado, pedir memoria da error y liberarla no
  hace nada. Hoy solo puede pasar durante un fallo, porque las interrupciones se apagan mientras se retiene un candado; hay
  que cambiarlo antes de usar varios núcleos (tarea 9).
- No hay bloques contiguos de más de 2 MiB, así que una lista del kernel no puede pasar de ese tamaño.
- No hay sustitutos temporales (`STUB`).

## Siguiente paso

1. Que el usuario revise y fusione la pull request de la tarea 8.
2. Tarea 9: varios núcleos. La lista de CPU ya sale de las tablas ACPI. Faltan los datos propios de cada núcleo, candados que
   esperen, y comprobar que los relojes de todos van a la vez.

## Pendiente del usuario

- Ejecutar el [script de inventario](../tools/hwinfo/README.md) en el Lenovo y el MSI, cuando pueda. El del HP está en
  [`HARDWARE.md`](HARDWARE.md).

## Datos del entorno en la nube

- Cada sesión empieza sin QEMU: ejecutar `tools/setup-dev.sh`.
- No hay KVM, así que QEMU emula: sin PCID, INVPCID, x2APIC, TSC-deadline ni núcleos P/E, e imita una CPU
  AMD. GitHub Actions sí tiene KVM.
- Las cifras de tiempo de la nube y de CI no sirven como rendimiento.
- PowerShell se descarga de `packages.microsoft.com` (paquete `powershell`).
