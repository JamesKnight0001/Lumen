# A small kernel

An x86-64 kernel written only in Lumen. It boots in QEMU, manages memory, runs preemptive tasks and has a shell on the serial port. A task that breaks is stopped and reported, and the rest goes on.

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
| `halt` | Stops the kernel. With the debug exit device, QEMU then ends with status 85 |

## The files

| File | Contents |
| --- | --- |
| `main.lm` | The start order |
| `serial.lm` | The serial port: lines out, typed bytes in |
| `frames.lm` | Physical memory, from the boot loader's memory map |
| `paging.lm` | Mapping and unmapping 4 KiB pages |
| `heap.lm` | Memory blocks of any size and alignment |
| `interrupts.lm` | CPU tables, saving and restoring tasks, fault reports |
| `tasks.lm` | Starting, switching and sleeping |
| `sync.lm` | Short sections that nothing interrupts |
| `shell.lm` | The commands |

Text formatting comes from the standard module `core`.

## What it does not do

It uses one CPU, the first GiB of memory and the serial port. All tasks run in kernel mode and share one address space. There are no user programs, disks, files or network.

`python tests/freestanding/run_kernel_example_test.py` types all of these commands and checks that the same work done twice uses no more memory.
