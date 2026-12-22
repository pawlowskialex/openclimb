/* Wahoo's bootloader starts applications at 0x29000, above the MBR and the
   S332 SoftDevice. RAM below 0x20006000 belongs to the SoftDevice while it is
   enabled. The flash length keeps the image small enough to leave room for
   the staging areas below 0x41000 (see install.rs). */
MEMORY
{
  FLASH : ORIGIN = 0x00029000, LENGTH = 48K
  RAM   : ORIGIN = 0x20006000, LENGTH = 40K
}
