# The stack reads a file of its repository outside its closure (read-outside):
# the bundle does not hold it, so once approved the apply fails, the file not
# being there.
output "readme" {
  value = file("../README.md")
}
