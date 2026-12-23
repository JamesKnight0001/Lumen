# A small kernel

An x86-64 kernel written only in Lumen. It boots in QEMU, manages memory, runs preemptive tasks and has a shell on the serial port. It also runs programs in user mode, each in an address space of its own. A task or program that breaks is stopped and reported, and the rest goes on.

## Run it

```powershell
lumen build examples/kernel/main.lm --kind freestanding --target x86_64-unknown-none -o kernel.elf
qemu-system-x86_64 -kernel kernel.elf -m 128M -display none -serial stdio -device isa-debug-exit,iobase=0xf4,iosize=0x04
```

```text
Lumen kernel
type help for the commands
> work
both workers got 1800000030000000
> stack
fault in digger: stack overflow, code at 0x00102b4b
> tasks
0  shell      ready     385 turns
1  digger     faulted   1 turns
2  worker b   done      180 turns
```

| Command | What it does |
| --- | --- |
| `mem`, `tasks` | Show free memory, and each task's state and turns on the CPU |
| `work` | Runs two tasks that calculate at the same time |
| `nap` | Runs a task that sleeps for 200 ms |
| `heap`, `pages` | Check the heap and the page tables |
| `read`, `divide`, `stack` | Run a task that reads a missing page, divides by zero, or fills its stack |
| `programs`, `run <name>` | List the programs, or run one for at most a second |
| `halt` | Stops the kernel. With the debug exit device, QEMU then ends with status 85 |

## User programs

A program is an ELF file that the boot loader passes to the kernel as a module. Build one with its own entry function and linker script, then name it after `-initrd` (separate several with commas):

```powershell
lumen build examples/kernel/programs/hello.lm --kind freestanding --target x86_64-unknown-none --no-start-stub --entry start --mcmodel large --linker-script examples/kernel/programs/program.ld -o hello.elf
qemu-system-x86_64 -kernel kernel.elf -initrd hello.elf -m 128M -display none -serial stdio -device isa-debug-exit,iobase=0xf4,iosize=0x04
```

```text
> run hello
hello from user mode, 42 and 1000, slept 50 ms
> run trespass
the kernel does not print its memory
reading it directly
fault in trespass: not allowed at 0x0000000000100000, code at 0x000000800000160f
```

`programs/system.lm` has the system calls: end, write, sleep and read the clock. `trespass`, `patch`, `seize` and `spin` try to read kernel memory, change their own code, turn interrupts off, and never stop.

## The files

| File | Contents |
| --- | --- |
| `main.lm` | The start order |
| `serial.lm` | The serial port: lines out, typed bytes in |
| `frames.lm` | Physical memory, from the boot loader's memory map |
| `paging.lm` | Mapping and unmapping 4 KiB pages, address spaces for programs |
| `heap.lm` | Memory blocks of any size and alignment |
| `interrupts.lm` | CPU tables, saving and restoring tasks, fault reports |
| `tasks.lm` | Starting, switching and sleeping |
| `programs.lm` | Loading ELF files |
| `calls.lm` | The system calls |
| `sync.lm` | Short sections that nothing interrupts |
| `shell.lm` | The commands |

Text formatting comes from the standard module `core`.

## What it does not do

It uses one CPU, the first GiB of memory and the serial port. There are no disks, files or network, and a program cannot start another one or ask for more memory.

`python tests/freestanding/run_kernel_example_test.py` types all of these commands and checks that the same work done twice uses no more memory.
